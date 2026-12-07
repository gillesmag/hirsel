use super::{assert_fix_compiles, check_single_source};

#[test]
fn field_reported_repairs_and_call_placeholders_check() {
    for (source, rule, applicability, expected) in [
        (
            "fn plus(a: u64, b: u32) -> u64 { a + b }\n",
            "LANG-21",
            "safe",
            "a + int.widen(b)",
        ),
        (
            "fn plus(mut a: i64, b: i32) { a += b }\n",
            "LANG-21",
            "safe",
            "a += int.widen(b)",
        ),
        (
            "fn attach() -> u64 { let f: fn(u64) -> u64 = fn(x: u32) -> u64 { 7u64 }; f(1u64) }\n",
            "LANG-13",
            "maybe",
            "fn(x: u64) -> u64",
        ),
        (
            "fn pair(a: u64, b: u64) -> u64 { a + b }\nfn complete() -> u64 { pair(1u64,) }\n",
            "LANG-11",
            "placeholder",
            "fail(\"TODO: pass b\")",
        ),
        (
            "fn invoke(value: u64) -> u64 { generate_unique(value) }\n",
            "LANG-7",
            "placeholder",
            "fn generate_unique[T0](arg0: T0) -> Never",
        ),
    ] {
        let (fixed, _) = assert_fix_compiles(source, rule, applicability);
        assert!(fixed.contains(expected), "{fixed}");
    }

    for source in [
        "fn plus(a: u32, b: u64) -> u32 { a + b }\n",
        "fn plus(a: u64, b: i32) -> u64 { a + b }\n",
    ] {
        let (_, diagnostics) = check_single_source(source);
        let row = diagnostics
            .iter()
            .find(|row| row["rule"] == "LANG-21")
            .unwrap();
        assert!(row.get("fixes").is_none(), "{row}");
    }
}
