/// PROG-3 detail, identical from the evaluator and both native backends: an
/// unwrap's error value, and the operands of a failed `assert(l OP r)`
/// (TESTING-2). Every expected detail is read off its source by hand.
fn failure_details() {
    use hirsel_core_eval::{self as eval, Outcome};
    const FIXTURE: &str = include_str!("../../../../core/front/fixtures/unwrap-abort.hirsel");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core");
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let long = "é".repeat(300);
    let truncated = format!("NotFound(\"{}...", "é".repeat(121));
    let cases = [
        ("abort_missing()".into(), "NotFound(\"missing\")"),
        ("abort_depth()".into(), "Deep(A(B(C(D(...)))))"),
        (format!("abort_long(\"{long}\")"), truncated.as_str()),
        ("abort_private()".into(), "Private(<AbortPrivate>)"),
    ];
    let mut programs: Vec<_> = cases.into_iter().map(|(expr, want)| {
        (format!("{FIXTURE}\npub fn main() -> Result[(), Exit] {{\n    let _ = {expr}\n    Ok(())\n}}\n"),
         "result.unwrap(take value)", "Unwrap", want, false)
    }).collect();
    programs.push((
        r#"fn absent(take p: Served[DirOp]) waits {
    let mut port = take p
    if let Some(take call) = provide.next(mut port) {
        let _ = provide.reply(mut port, take call, provide.dir_reply(Failed(NotFound)))
    }
}
pub fn main(tasks: Tasks) -> Result[(), Exit] waits {
    let (dir, port) = provide.dir(bytes 4096)
    let child = task.spawn(tasks, bytes 65536, take port, absent)
    let _ = result.unwrap(std.dir.narrow(dir, "missing"))
    let _ = task.join(take child)
    Ok(())
}
"#
        .into(),
        r#"let _ = result.unwrap(std.dir.narrow(dir, "missing"))"#,
        "Unwrap",
        "NotFound",
        true,
    ));
    programs.push((
        r#"type Problem = Key(Secret)
pub fn main() -> Result[(), Exit] {
    let material = string.into_bytes("unwrapped secret")
    let key = result.unwrap(secret.seal(take material, "mac"))
    let value: Result[(), Problem] = Error(Key(take key))
    result.unwrap(take value)
    Ok(())
}
"#
        .into(),
        "result.unwrap(take value)",
        "Unwrap",
        "Key([secret])",
        false,
    ));
    // FAIL-2 for core `assert`: the true assertion in `main` runs first and passes, so
    // a dropped check succeeds, an inverted one fails at `main`'s line, and a site
    // inside core names no line of this file. `n % 2` is 1 where 0 was asserted.
    programs.push((
        r#"fn half(n: u64) -> u64 {
    assert(n % 2 == 0)
    n / 2
}
pub fn main() -> Result[(), Exit] {
    assert(1u64 + 1 == 2)
    let _ = half(3)
    Ok(())
}
"#
        .into(),
        "assert(n % 2 == 0)",
        "Fail",
        "differ: 1 vs 0",
        false,
    ));
    programs.push((
        r#"fn message(n: i64) -> String {
    if n > 0 { fail("the passing assertion evaluated its message") }
    "expected positive, got \(n)"
}
fn require(n: i64) {
    assert(n > 0, message(n))
}
pub fn main() -> Result[(), Exit] {
    require(1)
    require(0 - 3)
    Ok(())
}
"#
        .into(),
        "assert(n > 0, message(n))",
        "Fail(\"expected positive, got -3\")",
        "left = -3, right = 0",
        false,
    ));
    // The first difference inside a record names its path: field `items`, element 1.
    const ITEMS: &str = r#"fn items(first: u64, last: u64, more: bool) -> List[u64] {
    let mut xs: List[u64] = list.new()
    list.push(mut xs, first)
    list.push(mut xs, last)
    if more {
        list.push(mut xs, 3u64)
    }
    xs
}
"#;
    programs.push((
        format!(
            r#"{ITEMS}type Order: key {{
    id: u64,
    items: List[u64]
}}
pub fn main() -> Result[(), Exit] {{
    let a = Order(id: 7u64, items: items(1u64, 2u64, false))
    let b = Order(id: 7u64, items: items(1u64, 5u64, false))
    assert(a == b)
    Ok(())
}}
"#
        ),
        "assert(a == b)",
        "Fail",
        "differ at .items[1]: 2 vs 5",
        false,
    ));
    // Equal prefixes of unequal lengths: the element only the left has, then the
    // lengths. Both operands are temporaries, still live on the failure edge.
    programs.push((
        format!(
            r#"{ITEMS}pub fn main() -> Result[(), Exit] {{
    assert(items(1u64, 2u64, true) == items(1u64, 2u64, false))
    Ok(())
}}
"#
        ),
        "assert(items(1u64, 2u64, true) == items(1u64, 2u64, false))",
        "Fail",
        "differ at [2]: 3 vs (missing); lengths: 3 vs 2",
        false,
    ));
    // Two 100-byte strings that differ at byte 60 show bytes 28..92 of each, the
    // 32 before the difference and the 32 from it, `...` marking both cut ends.
    let [left, right] = ['X', 'Y'].map(|c| format!("{}{c}{}", "a".repeat(60), "a".repeat(39)));
    let window = |c: char| format!("...\"{}{c}{}\"...", "a".repeat(32), "a".repeat(31));
    let strings = format!("differ at byte 60: {} vs {}", window('X'), window('Y'));
    programs.push((
        format!(
            r#"pub fn main() -> Result[(), Exit] {{
    let a: String = "{left}"
    let b: String = "{right}"
    assert(a == b)
    Ok(())
}}
"#
        ),
        "assert(a == b)",
        "Fail",
        strings.as_str(),
        false,
    ));
    // An ordering operator shows both operands, a signed one with its sign.
    programs.push((
        r#"pub fn main() -> Result[(), Exit] {
    let x: i64 = 0i64 - 3i64
    assert(x > 0i64)
    Ok(())
}
"#
        .into(),
        "assert(x > 0i64)",
        "Fail",
        "left = -3, right = 0",
        false,
    ));
    // An opaque operand shows its name only: nothing in it can be shown to differ,
    // so both values print.
    programs.push((
        r#"pub opaque type Token: key { value: String }
pub fn main() -> Result[(), Exit] {
    let a = Token(value: "first")
    let b = Token(value: "second")
    assert(a == b)
    Ok(())
}
"#
        .into(),
        "assert(a == b)",
        "Fail",
        "left = <Token>, right = <Token>",
        false,
    ));
    // A comparison that is not the whole argument reports the site only.
    programs.push((
        r#"pub fn main() -> Result[(), Exit] {
    let x: u64 = 1u64
    assert(x == 2u64 || x == 3u64)
    Ok(())
}
"#
        .into(),
        "assert(x == 2u64 || x == 3u64)",
        "Fail",
        "",
        false,
    ));
    // No leak: the detail stays out of band. An `isolate`d assertion's message is
    // `"assert"` alone, and failing again with a copy of it shows no detail.
    programs.push((
        r#"fn mismatch(n: u64) -> u64 {
    assert(n == 2u64)
    n
}
fn caught() -> String {
    let attempt = isolate(fn() -> u64 { mismatch(1u64) })
    let Ok(Error(take causes)) = take attempt else { return string.from("none") }
    for c in causes {
        return match c.kind {
            Fail(m) => string.from(m),
            _ => string.from("other"),
        }
    }
    string.from("empty")
}
pub fn main() -> Result[(), Exit] {
    let message = caught()
    fail(take message)
}
"#
        .into(),
        "fail(take message)",
        "Fail",
        "",
        false,
    ));
    for (source, raising, cause, want, directory) in programs {
        let dir = tempfile::tempdir().unwrap();
        let mut request = source_request(&source, dir.path());
        request.inputs.packages[1] =
            PackageManifest::directory(&root.join("core"), package("core"), true).unwrap();
        if directory {
            request.inputs.packages[0].dependencies.push(package("std"));
            request
                .inputs
                .packages
                .push(CheckRequest::source_std(&root.join("std")).unwrap());
        }
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        assert!(
            product.accepted(),
            "{:?} {:?}",
            product.diagnostics,
            product.incomplete
        );
        let root = Identity::plain(entry.clone());
        let units = product
            .units(
                vec![root.clone()],
                hirsel_core_driver::InstanceLimit::fixed(1024),
            )
            .unwrap();
        let (module, function) =
            hirsel_core_materialize::join(&units.modules().unwrap(), &root).unwrap();
        let grants: &[u64] = if directory { &[0] } else { &[] };
        let report = eval::run(&module, function, grants, 1 << 20);
        let kind = cause.split_once('(').map_or(cause, |(kind, _)| kind);
        let head = if cause == "Fail" {
            "Fail(\"assert\")"
        } else {
            cause
        };
        assert_eq!(report.outcome, Outcome::Failed(vec![kind.into()]));
        assert_eq!(report.heads, [head]);
        let detail = (!want.is_empty()).then(|| want.to_owned());
        assert_eq!(report.details, [detail], "{source}");
        let line = source
            .lines()
            .position(|line| line.trim() == raising)
            .unwrap()
            + 1;
        // `let _ = ` precedes the failure in the directory probe.
        let column = if directory { 13 } else { 5 };
        for backend in [Backend::Cranelift, Backend::Llvm] {
            let mut options = native_options(backend, dir.path());
            if directory {
                options.grant_mask = 1 << grant_kind("Tasks").unwrap();
            }
            let built = product.build(&entry, &options).unwrap();
            let output = Command::new(&built.executable).output().unwrap();
            assert_eq!(output.status.code(), Some(101), "{backend:?}: {output:?}");
            let expected = if want.is_empty() {
                format!("{head} at app@1/main.hirsel:{line}:{column}\n")
            } else {
                format!("{head} at app@1/main.hirsel:{line}:{column}: {want}\n")
            };
            assert_eq!(
                String::from_utf8(output.stderr).unwrap(),
                expected,
                "{backend:?} {source}"
            );
        }
    }
}
