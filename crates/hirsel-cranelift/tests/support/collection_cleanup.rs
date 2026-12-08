mod collection_cleanup {
    use super::*;

    #[test]
    fn collection_cleanup_runs_the_row_finalizer_before_its_fields() {
        let kernel = include_str!("../../../hirsel-core-ir/samples/kernel.core");
        let source = kernel
            .replace(
                "sig g0 =",
                "type t10 = own \"Rows\" { rows: seq t7 }\nsig g0 =",
            )
            .replace(
                "fn f0 =",
                "inst n11 = samples@0/kernel/drop_rows [] []\nfn f0 =",
            )
            + r#"
fn f11 = n11 g3 {
  slot s0 = t10
  addr a0 = s0 : t10
  addr a1 = s0 byte v0 : ptr(storage seq t7)
  addr a2 = s0 byte v1 : u64
  addr a3 = s0 byte v2 : u64
  addr a4 = v5 byte v0 : u64
  addr a5 = v5 byte v1 : ptr(node t0)
b0:
  live s0
  v0: u64 = const 0
  v1: u64 = const 8
  v2: u64 = const 16
  v3: u64 = const 1
  v4: u64 = const 7
  v5: ptr(storage seq t7), v6: u64 = alloc for seq t7 capacity v3 align 8 charge v2
  v7: ptr(node t0) = call f0 g0 (v0)
  address a0
  address a1
  address a2
  address a3
  address a4
  address a5
  store a1, v5
  store a2, v3
  store a3, v3
  store a4, v4
  store a5, v7
  drop a0 t10
  dead s0
  return
}
"#;
        // Fin.drop copies the row tag into the resource before the resource drops.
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

        // The unsafe layout is now refused by CoreIR checking, never executed.
        let columns = source.replace("seq t7", "columns t7");
        let columns = text::parse(&columns).unwrap();
        let refusal = c::wf::module(&columns).unwrap_err();
        assert!(refusal.to_string().contains("Fin"), "{refusal}");
        assert!(refusal.to_string().contains("finalizer"), "{refusal}");
    }
}
