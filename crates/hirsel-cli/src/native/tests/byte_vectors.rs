use super::PackageLaw;
use hirsel_core_driver::{native::Link, test_fixtures::test_link};
use std::fmt::Write as _;

#[test]
fn large_byte_vector_compiles_under_memory_limit() {
    const CHUNKS: usize = 640;
    const WIDTH: usize = 48;
    let len = CHUNKS * WIDTH;
    let mut source = format!(
        "pub fn vector() -> Bytes {{\n    let mut out: Bytes = list.with_capacity({len})\n"
    );
    for chunk in 0..CHUNKS {
        source.push_str("    list.append(mut out, b\"");
        for offset in 0..WIDTH {
            write!(source, "\\x{:02x}", (chunk + offset) % 256).unwrap();
        }
        source.push_str("\")\n");
    }
    source.push_str("    out\n}\n");

    let test = format!(
        "@test
fn checks_vector() -> Result[(), ()] {{
    let out = vectors.vector()
    assert(list.len(out) == {len})
    let mut i: u64 = 0
    while i < {len} {{
        assert(int.widen(out[i]) == ((i / {WIDTH}) + (i % {WIDTH})) % 256)
        i += 1
    }}
    Ok(())
}}\n"
    );

    let law = PackageLaw::new();
    law.manifest(
        "app",
        "local/app",
        "1.0.0",
        r#"sources: [("vectors.hirsel", "vectors")], dependencies: [], tests: Some(Tests(
            sources: [("tests.hirsel", "tests")], root_limit: Some(134217728), grants: [], runs: [],
        )),"#,
    );
    law.write("app/vectors.hirsel", source);
    law.write("app/tests.hirsel", test);
    let Link::Driver(cc) = test_link() else {
        unreachable!()
    };
    for backend in ["cranelift", "llvm"] {
        let mut command = law.command(
            &[
                "test",
                "app",
                "--exact",
                "local/app@1/tests/checks_vector",
                "--backend",
                backend,
                "--cc",
                cc.to_str().unwrap(),
                "--rerun",
                "-j1",
            ],
            "packages",
        );
        command
            .env("HIRSEL_NO_RESIDENT", "1")
            .env("HIRSEL_MEMORY_LIMIT", "2G");
        let stdout = PackageLaw::pass(PackageLaw::output(command));
        assert!(
            stdout.contains("pass executed local/app@1/tests/checks_vector"),
            "{backend}: {stdout}"
        );
    }
}
