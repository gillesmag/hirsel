mod collection_cleanup {
    use super::*;

    #[test]
    fn collection_cleanup_runs_the_row_finalizer_before_its_fields() {
        let sample = include_str!("../../../hirsel-core-ir/samples/finalizer.core");
        let source = sample
            .replace(
                "sig g0 =",
                "type t10 = own \"Rows\" { rows: seq t7 }\nsig g0 =",
            )
            .replace(
                "fn f0 =",
                "inst n11 = samples@0/finalizer/drop_rows [] []\nfn f0 =",
            )
            + r#"
fn f11 = n11 g3 {
  slot s0 = t10
  slot s1 = t7
  addr a0 = s0 : t10
  addr a1 = s1 : t7
  addr a2 = a1 field 0 : u64
  addr a3 = a1 field 1 : ptr p0
  addr a4 = a0 field 0 seq len : u64
  addr a5 = a0 field 0 seq cap : u64
b0:
  v0: u64 = const 0
  v1: ptr(storage seq t7) = const 0x0
  v2: u64 = const 16
  v3: u64 = const 1
  v4: u64 = const 7
  v5: ptr(storage seq t7), v6: u64 = alloc for seq t7 capacity v3 align 8 charge v2
  v11: bool = ne v5, v1
  branch v11, b1, b4
b1:
  live s0
  live s1
  v7: ptr p0 = call f0 g0 (v0)
  address a0
  carrier a0 block v5, v0, v3
  address a1
  address a2
  address a3
  address a4
  address a5
  store a2, v4
  store a3, v7
  v8: u64 = read a4
  v9: u64 = read a5
  v10: bool = lt v8, v9
  branch v10, b2, b3
b2:
  seq_push a0, a1
  dead s1
  drop a0 t10
  dead s0
  return
b3:
  drop a1 t7
  dead s1
  drop a0 t10
  dead s0
  raise bounds
b4:
  raise unwrap
}
"#;
        let module = text::parse(&source).unwrap();
        c::wf::module(&module).unwrap();
        let report = eval::run(&module, FuncId(11), &[], 1_000);
        assert_eq!(report.trace, [7]);
        execute_reports(
            &module,
            &[(FuncId(11), vec![])],
            false,
            1_000,
            None,
            Some(std::slice::from_ref(&report)),
        );

        let columns = source.replace("seq t7", "columns t7");
        let columns = text::parse(&columns).unwrap();
        let refusal = c::wf::module(&columns).unwrap_err();
        assert!(refusal.to_string().contains("Fin"), "{refusal}");
        assert!(refusal.to_string().contains("finalizer"), "{refusal}");
    }
}
