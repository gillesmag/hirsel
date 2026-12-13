use super::*;

#[test]
fn a_grow_moves_its_carrier_or_stops() {
    let owned = (
        "  v4: ptr(storage seq u64), v5: u64 = alloc for seq u64 capacity v7 align 8 charge v3\n  v21: ptr(storage seq u64) = const 0x0\n  v22: bool = ne v4, v21\n",
        "  carrier a0 block v4, v6, v7\n  address a1\n  v8: u64 = const 42\n  store a1, v8\n",
    );
    let module = |(alloc, form): (&str, &str), pre: &str, grow: &str, post: &str| {
        let a4 = if pre.is_empty() {
            ""
        } else {
            "  addr a4 = v25 : u64\n"
        };
        format!(
            "core v1\ntype t0 = own \"List\" {{ items: seq u64 }}\nstatic d0 = align 8 hex 2a00000000000000\nsig g0 = () -> (u64, u64)\ninst n0 = core@1/m/k [] []\nfn f0 = n0 g0 {{\n  slot s0 = t0\n  addr a0 = s0 : t0\n  addr a1 = s0 field 0 deref index v0 : u64\n  addr a2 = s0 field 0 deref index v0 : u64\n  addr a3 = s0 field 0 seq len : u64\n{a4}b0:\n  live s0\n  v0: u64 = const 0\n  v1: u64 = const 0\n  v2: u64 = const 8\n  v3: u64 = const 16\n  v6: u64 = const 1\n  v7: u64 = const 2\n  address a0\n{alloc}  branch v22, b1, b4\nb1:\n{form}  v9: u64 = const 32\n  v10: u64 = const 0\n  v11: u64 = const 0\n  v12: u64 = const 4\n  v13: u64 = const 8\n  v14: u64 = const 16\n{pre}  {grow}\n  v17: ptr(storage seq u64) = const 0x0\n  v18: bool = ne v15, v17\n  branch v18, b2, b3\nb2:\n{post}  jump b3\nb3:\n  address a3\n  v23: u64 = read a3\n  v24: bool = lt v0, v23\n  branch v24, b5, b6\nb4:\n  dead s0\n  return v0, v0\nb5:\n  address a2\n  v20: u64 = read a2\n  drop a0 t0\n  dead s0\n  return v20, v16\nb6:\n  v19: u64 = const 0\n  drop a0 t0\n  dead s0\n  return v19, v16\n}}\n"
        )
    };
    let grow = "v15: ptr(storage seq u64), v16: u64 = grow a0 align 8 charge v9 capacity v12 moved v13 refund v14";
    let eval_only = |m: &Module, limit: u64| {
        std::panic::catch_unwind(|| eval::run(m, FuncId(0), &[], limit))
            .map(|r| (r.outcome, r.used))
            .map_err(|e| match e.downcast::<String>() {
                Ok(s) => *s,
                Err(e) => e
                    .downcast::<&str>()
                    .map_or_else(|_| String::new(), |s| s.to_string()),
            })
    };
    let run = |text: &str, limit: u64| {
        let m = load("grow", text);
        wf::module(&m).unwrap();
        eval_only(&m, limit)
    };
    assert_eq!(
        run(&module(owned, "", grow, ""), u64::MAX),
        Ok((eval::Outcome::Returned(vec![42, 0]), 0))
    );
    assert_eq!(
        run(&module(owned, "", grow, ""), 40),
        Ok((eval::Outcome::Returned(vec![42, 24]), 0))
    );
    let fixed = (
        "  v4: ptr(storage seq u64) = const 0x0\n  v5: u64 = const 0\n  v21: ptr(storage seq u64) = const 0x0\n  v22: bool = eq v0, v0\n",
        "  carrier a0 static d0 len 1\n  address a1\n  v8: u64 = const 42\n",
    );
    let m = load(
        "grow",
        &module(
            owned,
            "  v25: ptr(place u64) = pointer a1\n",
            grow,
            "  address a4\n  v26: u64 = read a4\n",
        ),
    );
    let err = wf::module(&m).expect_err("a pointer walked after its block grew");
    assert!(
        err.contains("a borrow used where its place may have died"),
        "{err}"
    );
    let err = eval_only(&m, u64::MAX).expect_err("a walk into the old block");
    assert!(err.contains("use of a freed block"), "{err}");
    for (setup, pre, grow, post, stop) in [
        (
            owned,
            "",
            &*grow.replace("moved v13", "moved v3"),
            "",
            "another byte count",
        ),
        (
            owned,
            "",
            &grow.replace("refund v14", "refund v9"),
            "",
            "another charge",
        ),
        (
            owned,
            "",
            &grow.replace("capacity v12", "capacity v1"),
            "",
            "does not hold",
        ),
        (fixed, "", grow, "", "capacity 0"),
    ] {
        let err = run(&module(setup, pre, grow, post), u64::MAX).expect_err(stop);
        assert!(err.contains(stop), "expected `{stop}`, got `{err}`");
    }
    let m = parse(&module(owned, "", &grow.replace("grow a0", "grow a1"), "")).unwrap();
    let err = wf::module(&m).expect_err("a grow of an element");
    assert!(err.contains("not a sequence carrier"), "{err}");
}
