use super::*;

#[test]
fn text_fixed_span_and_pointer_views_use_packed_unaligned_bytes() {
    let source = include_str!("../../../tests/core_runtime/text_span.core");
    let module = text::parse(source).unwrap();
    wf::module(&module).unwrap();
    let expected = eval::run(&module, FuncId(0), &[], 256);
    assert_eq!(
        expected.outcome,
        eval::Outcome::Returned(vec![3, 2, 22, 2_189_672])
    );
    agree_cases(
        &module,
        &[Case {
            function: FuncId(0),
            args: vec![],
            limit: 256,
            injection: None,
        }],
        true,
    );
}

#[test]
fn locator_at_word_reads_back_with_facts() {
    let source = r#"core v1
type t0 = own "app@1/main/Cursor" { loc: locator text }
static d0 = align 8 hex 0700000000000000020000000000000001006102006263
sig g0 = () -> (u64, u64)
inst n0 = app@1/main/at [] []
fn f0 = n0 g0 {
  slot s0 = t0
  addr a0 = s0 : t0
b0:
  live s0
  address a0
  carrier a0 static_locator d0 offset 3
  v0: u64 = locator_at a0
  v1: u64 = locator_width a0
  return v0, v1
}
"#;
    let module = text::parse(source).unwrap();
    wf::module(&module).unwrap();
    assert_eq!(
        eval::run(&module, FuncId(0), &[], 256).outcome,
        eval::Outcome::Returned(vec![3, 2])
    );
    agree_cases(
        &module,
        &[Case {
            function: FuncId(0),
            args: vec![],
            limit: 256,
            injection: None,
        }],
        true,
    );
}

#[test]
fn ordinary_rows_have_the_same_memory_metadata_under_writer_names() {
    fn loads_and_stores(name: &str) -> Vec<String> {
        let source = format!(
            r#"core v1
type t0 = scoped "{name}" {{ count: u64, cursor: u64 }}
sig g0 = (&mut t0, u64) -> (u64)
inst n0 = app@1/main/update [] []
fn f0 = n0 g0 {{
  addr a0 = v0 : t0
  addr a1 = a0 field 1 : u64
b0(v0: ptr(place t0), v1: u64):
  address a0
  address a1
  v2: u64 = read a1
  store a1, v1
  return v2
}}
"#
        );
        let module = text::parse(&source).unwrap();
        wf::module(&module).unwrap();
        emit_ir_with_facts(&module, false, true)
            .unwrap()
            .lines()
            .filter(|line| {
                line.contains("load i64,") || line.trim_start().starts_with("store i64 ")
            })
            .map(str::to_owned)
            .collect()
    }
    let ordinary = loads_and_stores("Bookkeeping");
    assert!(ordinary.iter().any(|line| line.contains("load i64,")));
    assert!(ordinary.iter().any(|line| line.contains("store i64 ")));
    for name in ["$hirsel.writer.state", "$hirsel.writer.destination-state"] {
        assert_eq!(loads_and_stores(name), ordinary);
    }
}
