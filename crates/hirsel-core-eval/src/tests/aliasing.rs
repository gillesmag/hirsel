use super::*;

#[test]
fn loans_stop_producer_aliasing() {
    let module = |main: &str, callee: &str| {
        format!(
            "core v1\ntype t0 = own \"P\" {{ a: u64 }}\nsig g0 = () -> ()\nsig g1 = (&view t0, &mut t0) -> ()\nsig g2 = (&view t0, borrow mut(place t0)) -> ()\nsig g3 = (&take t0, &mut t0) -> ()\nsig g4 = (&view t0, &take t0) -> ()\nsig g5 = (&take t0, borrow mut(place t0)) -> ()\ninst n0 = p@0/m/main [] []\ninst n1 = p@0/m/callee [] []\nfn f0 = n0 g0 {{\n  slot s0 = t0\n  slot s1 = t0\n  addr a0 = s0 : t0\n  addr a1 = s1 : t0\n  addr a2 = s0 field 0 : u64\n  addr a3 = s1 field 0 : u64\nb0:\n  live s0\n  live s1\n  address a0\n  address a1\n  address a2\n  address a3\n  v0: u64 = const 0\n  store a2, v0\n  store a3, v0\n{main}  return\n}}\n{callee}",
            main = main.replace("v0", "v1")
        )
    };
    let write = |sig: &str, base: &str| {
        format!(
            "fn f1 = n1 {sig} {{\n  addr a0 = {base} : t0\n  addr a1 = a0 field 0 : u64\nb0(v0: ptr(place t0), v1: ptr(place t0)):\n  address a0\n  address a1\n  v2: u64 = const 1\n  store a1, v2\n  return\n}}\n"
        )
    };
    let (mutate, poke) = (write("g1", "v1"), write("g2", "v1"));
    let eval_only = |text: &str| {
        let m = parse(text).unwrap();
        std::panic::catch_unwind(|| {
            eval::run_nans(&m, FuncId(0), &[], u64::MAX, eval::Nans::Canonical)
        })
        .map(|(_, checked)| checked.loans)
        .map_err(|e| {
            e.downcast::<String>().map_or_else(
                |e| {
                    e.downcast::<&str>()
                        .map_or_else(|_| String::new(), |s| (*s).to_owned())
                },
                |s| *s,
            )
        })
    };
    let wf_err = |text: &str| wf::module(&parse(text).unwrap()).expect_err(text);
    let run = |text: &str| {
        let m = parse(text).unwrap();
        wf::module(&m).unwrap();
        std::panic::catch_unwind(|| {
            eval::run_nans(&m, FuncId(0), &[], u64::MAX, eval::Nans::Canonical)
        })
        .map(|(_, checked)| checked.loans)
        .map_err(|e| {
            e.downcast::<String>().map_or_else(
                |e| {
                    e.downcast::<&str>()
                        .map_or_else(|_| String::new(), |s| (*s).to_owned())
                },
                |s| *s,
            )
        })
    };
    assert_eq!(
        run(&module("  call f1 g1 (&a0, &a1)\n", &mutate)),
        Ok(2),
        "distinct places run, and both loans are checked"
    );
    for (call, callee) in [
        ("  call f1 g1 (&a0, &a0)\n", mutate.clone()),
        ("  call f1 g3 (&a0, &a0)\n", write("g3", "v1")),
    ] {
        let text = module(call, &callee);
        let err = wf_err(&text);
        assert!(err.contains("a mut place overlaps argument"), "got `{err}`");
        let shared = eval_only(&text).unwrap_err();
        assert!(
            shared.contains("overlaps another argument's place"),
            "got `{shared}`"
        );
    }
    let reader = "fn f1 = n1 g4 {\n  addr a0 = v0 : t0\n  addr a1 = a0 field 0 : u64\n  addr a2 = v1 : t0\n  addr a3 = a2 field 0 : u64\nb0(v0: ptr(place t0), v1: ptr(place t0)):\n  address a0\n  address a1\n  address a2\n  address a3\n  v2: u64 = read a1\n  v3: u64 = read a3\n  return\n}\n";
    assert_eq!(run(&module("  call f1 g4 (&a0, &a0)\n", reader)), Ok(2));
    for (call, callee) in [
        (
            "  v0: ptr(place t0) = pointer a0\n  call f1 g2 (&a0, v0)\n",
            poke.clone(),
        ),
        (
            "  v0: ptr(place t0) = pointer a0\n  call f1 g5 (&a0, v0)\n",
            write("g5", "v1"),
        ),
    ] {
        let text = module(call, &callee);
        let err = wf_err(&text);
        assert!(
            err.contains("a mut place overlaps argument 0"),
            "got `{err}`"
        );
        let lent = eval_only(&text).unwrap_err();
        assert!(
            lent.contains("into a lent view or take place"),
            "got `{lent}`"
        );
    }
    let cell = |call: &str| {
        format!(
            "core v1\nsig g0 = () -> (u64)\nsig g1 = (&mut u64, &mut u64) -> ()\ninst n0 = p@0/m/main [] []\ninst n1 = p@0/m/callee [] []\nfn f0 = n0 g0 {{\n  slot s0 = u64\n  slot s1 = u64\n  addr a0 = s0 : u64\n  addr a1 = s1 : u64\nb0:\n  live s0\n  live s1\n  address a0\n  address a1\n  v0: u64 = const 5\n  store a0, v0\n  store a1, v0\n  call f1 g1 ({call})\n  v1: u64 = read a0\n  dead s1\n  dead s0\n  return v1\n}}\nfn f1 = n1 g1 {{\n  addr a0 = v0 : u64\nb0(v0: ptr(place u64), v1: ptr(place u64)):\n  address a0\n  v2: u64 = const 7\n  store a0, v2\n  return\n}}\n"
        )
    };
    let m = parse(&cell("&a0, &a1")).unwrap();
    wf::module(&m).unwrap();
    let (report, checked) = eval::run_nans(&m, FuncId(0), &[], u64::MAX, eval::Nans::Canonical);
    assert_eq!(
        (report.outcome, checked.loans),
        (eval::Outcome::Returned(vec![7]), 2)
    );
    let twice = cell("&a0, &a0");
    let err = wf_err(&twice);
    assert!(err.contains("a mut place overlaps argument"), "got `{err}`");
    let shared = eval_only(&twice).unwrap_err();
    assert!(
        shared.contains("overlaps another argument's place"),
        "got `{shared}`"
    );
    let words = |second: &str| {
        format!(
            "core v1\ntype t0 = scoped \"Env\" {{ c0: ptr p0, c1: ptr p0 }}\npointee p0 = place u64\npointee p1 = place t0\nsig g0 = () -> (u64)\nsig g1 = (borrow view p1) -> (u64)\nsig g2 = (&mut u64, &mut u64) -> (u64)\ninst n0 = p@0/m/fill [] []\ninst n1 = p@0/m/body [] []\ninst n2 = p@0/m/write [] []\nfn f0 = n0 g0 {{\n  slot s0 = u64\n  slot s1 = u64\n  slot s2 = t0\n  addr a0 = s0 : u64\n  addr a1 = s1 : u64\n  addr a2 = s2 : t0\n  addr a3 = a2 field 0 : ptr p0\n  addr a4 = a2 field 1 : ptr p0\nb0:\n  live s0\n  live s1\n  live s2\n  address a0\n  address a1\n  v0: u64 = const 5\n  store a0, v0\n  store a1, v0\n  v1: ptr p0 = pointer a0\n  v2: ptr p0 = pointer {second}\n  address a2\n  address a3\n  address a4\n  store a3, v1\n  store a4, v2\n  v3: ptr p1 = pointer a2\n  jump b1\nb1:\n  v4: u64 = call f1 g1 (v3)\n  dead s2\n  dead s1\n  dead s0\n  return v4\n}}\nfn f1 = n1 g1 {{\n  addr a0 = v0 field 0 : ptr p0\n  addr a1 = v0 field 1 : ptr p0\n  addr a2 = v1 : u64\n  addr a3 = v2 : u64\nb0(v0: ptr p1):\n  address a0\n  v1: ptr p0 = read a0\n  address a1\n  v2: ptr p0 = read a1\n  address a2\n  address a3\n  v3: u64 = call f2 g2 (&a2, &a3)\n  return v3\n}}\nfn f2 = n2 g2 {{\n  addr a0 = v0 : u64\n  addr a1 = v1 : u64\nb0(v0: ptr p0, v1: ptr p0):\n  address a0\n  address a1\n  v2: u64 = const 7\n  store a0, v2\n  v3: u64 = read a1\n  return v3\n}}\n"
        )
    };
    let m = parse(&words("a1")).unwrap();
    wf::module(&m).unwrap();
    let (report, _) = eval::run_nans(&m, FuncId(0), &[], u64::MAX, eval::Nans::Canonical);
    assert_eq!(report.outcome, eval::Outcome::Returned(vec![5]));
    let aliased = words("a0");
    let err = wf_err(&aliased);
    assert!(err.contains("f0: b1: "), "got `{err}`");
    let shared = eval_only(&aliased).unwrap_err();
    assert!(
        shared.contains("overlaps another argument's place"),
        "got `{shared}`"
    );
    let box_probe = r#"core v1
type t0 = own "p@0/m/List" { items: seq u64 }
type t1 = own "p@0/m/Holder" { node: box t0 }
type t2 = scoped "p@0/m/Span" { data: view seq u64 }
pointee p0 = node box t0
pointee p1 = storage seq u64
sig g0 = () -> (u64)
sig g1 = (&view t1) -> ()
inst n0 = p@0/m/probe [] []
inst n1 = p@0/m/swap [] []
fn f0 = n0 g0 {
  slot s0 = t1
  slot s1 = t2
  addr a0 = s0 : t1
  addr a1 = s0 field 0 : ptr p0
  addr a2 = v1 : t0
  addr a3 = a2 field 0 deref index v5 : u64
  addr a4 = s0 field 0 deref : t0
  addr a5 = s1 : t2
  addr a6 = a5 field 0 deref index v5 : u64
  addr a7 = a4 field 0 seq len : u64
  addr a8 = a5 field 0 seq len : u64
b0:
  v0: u64 = const 24
  v1: ptr p0, v2: u64 = alloc for box t0 v0 align 8 charge v0
  v3: ptr p0 = const 0x0
  v4: bool = ne v1, v3
  branch v4, b1, b7
b1:
  v5: u64 = const 0
  v6: u64 = const 1
  v7: u64 = const 16
  v8: u64 = const 2
  v9: ptr p1, v10: u64 = alloc for seq u64 capacity v8 align 8 charge v7
  v11: ptr p1 = const 0x0
  v12: bool = ne v9, v11
  branch v12, b2, b6
b2:
  live s0
  live s1
  address a0
  address a1
  address a2
  carrier a2 block v9, v8, v8
  v13: u64 = const 42
  address a3
  store a3, v13
  store a1, v1
  address a4
  address a7
  v14: u64 = read a7
  v15: bool = le v6, v14
  branch v15, b3, b5
b3:
  address a5
  carrier a5 slice a4, v5, v6
  address a8
  v16: u64 = read a8
  v17: bool = lt v5, v16
  branch v17, b4, b5
b4:
  address a6
  call f1 g1 (&a0)
  v18: u64 = read a6
  drop a0 t1
  dead s1
  dead s0
  return v18
b5:
  drop a0 t1
  dead s1
  dead s0
  return v5
b6:
  free v1 charge v0
  return v5
b7:
  v19: u64 = const 0
  return v19
}
fn f1 = n1 g1 {
  addr a0 = v0 field 0 deref : t0
  addr a1 = a0 field 0 seq data : ptr p1
b0(v0: ptr(place t1)):
  address a0
  address a1
  v1: ptr p1 = take a1
  v2: u64 = const 16
  free v1 charge v2
  v3: u64 = const 2
  v4: ptr p1, v5: u64 = alloc for seq u64 capacity v3 align 8 charge v2
  v6: ptr p1 = const 0x0
  v7: bool = ne v4, v6
  branch v7, b1, b2
b1:
  v8: u64 = const 0
  carrier a0 block v4, v8, v3
  return
b2:
  carrier a0 empty
  return
}
"#;
    let err = wf_err(box_probe);
    assert!(err.contains("f0: b4: "), "got `{err}`");
    let uaf = eval_only(box_probe).unwrap_err();
    assert!(uaf.contains("use of a freed block"), "got `{uaf}`");
    let err = wf_err(&module("", &write("g5", "v0")));
    assert!(
        err.contains("writes a take parameter's place"),
        "got `{err}`"
    );
    for callee in [
        write("g2", "v0"),
        "fn f1 = n1 g2 {\n  addr a0 = v0 : t0\n  addr a1 = v2 : t0\n  addr a2 = a1 field 0 : u64\nb0(v0: ptr(place t0), v1: ptr(place t0)):\n  address a0\n  v2: ptr(place t0) = pointer a0\n  address a1\n  address a2\n  v3: u64 = const 1\n  store a2, v3\n  return\n}\n".into(),
    ] {
        let m = parse(&module("", &callee)).unwrap();
        let err = wf::module(&m).expect_err("a write into a view parameter");
        assert!(err.contains("writes a view parameter's place"), "got `{err}`");
    }
    for (holder, body) in [
        (
            "box",
            "  addr a1 = a0 field 0 : ptr(node box t0)\n  addr a2 = a0 field 0 deref : t0\n  addr a3 = v2 : t0\nb0(v0: ptr(place t1), v1: ptr(place t1)):\n  address a0\n  address a1\n  v2: ptr(node box t0) = read a1\n",
        ),
        (
            "rc",
            "  addr a1 = v1 : t1\n  addr a2 = a0 field 0 deref : t0\n  addr a3 = a1 field 0 deref : t0\nb0(v0: ptr(place t1), v1: ptr(place t1)):\n  address a0\n  address a1\n",
        ),
        (
            "box",
            "  addr a1 = a0 field 0 : ptr(node box t0)\n  addr a2 = a0 field 0 deref byte v3 : t0\n  addr a3 = v2 byte v4 : t0\nb0(v0: ptr(place t1), v1: ptr(place t1)):\n  address a0\n  address a1\n  v2: ptr(node box t0) = read a1\n  v3: u64 = const 0\n  v4: u64 = const 0\n",
        ),
        (
            "rc",
            "  addr a1 = a0 field 1 : u64\n  addr a2 = a0 field 0 deref : t0\n  addr a3 = a0 field 2 deref : t0\nb0(v0: ptr(place t1), v1: ptr(place t1)):\n  address a0\n  address a1\n",
        ),
    ] {
        let text = format!(
            "core v1\ntype t0 = own \"P\" {{ a: u64 }}\ntype t1 = own \"Holder\" {{ root: {holder} t0, n: u64, other: {holder} t0 }}\nsig g0 = (&mut t1, &mut t1) -> ()\nsig g1 = (&mut t0, &mut t0) -> ()\ninst n0 = p@0/m/main [] []\ninst n1 = p@0/m/callee [] []\nfn f0 = n0 g0 {{\n  addr a0 = v0 : t1\n{body}  address a2\n  address a3\n  call f1 g1 (&a2, &a3)\n  return\n}}\nfn f1 = n1 g1 {{\nb0(v0: ptr(place t0), v1: ptr(place t0)):\n  return\n}}\n"
        );
        let err = wf_err(&text);
        assert!(err.contains("a mut place overlaps argument"), "got `{err}`");
    }
    let lend = |sigs: &str, body: &str| {
        format!(
            "core v1\ntype t0 = own \"P\" {{ a: u64 }}\ntype t1 = own \"Holder\" {{ root: box t0 }}\ntype t2 = own \"Two\" {{ x: t0, y: t0 }}\nsig g0 = (&mut t1) -> ()\n{sigs}inst n0 = p@0/m/main [] []\ninst n1 = p@0/m/callee [] []\ninst n2 = p@0/m/make [] []\nfn f0 = n0 g0 {{\n  addr a0 = v0 : t1\n  addr a1 = a0 field 0 : ptr(node box t0)\n  addr a2 = a0 field 0 deref : t0\n{body}  return\n}}\nfn f1 = n1 g1 extern\nfn f2 = n2 g2 extern\n"
        )
    };
    for (sigs, body) in [
        (
            "sig g1 = (&mut t0, &mut t0) -> ()\nsig g2 = () -> ()\n",
            "  addr a3 = v2 : t0\nb0(v0: ptr(place t1)):\n  address a0\n  address a2\n  v1: ptr(place t0) = pointer a2\n  jump b1(v1)\nb1(v2: ptr(place t0)):\n  address a3\n  call f1 g1 (&a3, &a2)\n",
        ),
        (
            "sig g1 = (&mut t0, borrow mut(node box t0)) -> ()\nsig g2 = () -> ()\n",
            "b0(v0: ptr(place t1)):\n  address a0\n  address a1\n  address a2\n  v1: ptr(node box t0) = read a1\n  call f1 g1 (&a2, v1)\n",
        ),
        (
            "sig g1 = (&mut t0, &mut t0) -> ()\nsig g2 = () -> (own(place t2))\n",
            "  addr a3 = v1 : t2\n  addr a4 = a3 field 0 : t0\n  addr a5 = v1 : t2\n  addr a6 = a5 field 0 : t0\nb0(v0: ptr(place t1)):\n  v1: ptr(place t2) = call f2 g2 ()\n  address a3\n  address a4\n  address a5\n  address a6\n  call f1 g1 (&a4, &a6)\n",
        ),
    ] {
        let err = wf_err(&lend(sigs, body));
        assert!(err.contains("a mut place overlaps argument"), "got `{err}`");
    }
    let admitted =
        |text: &str| wf::module(&parse(text).unwrap()).map_err(|e| format!("{e}\n{text}"));
    let boxed = |loan: &str| {
        format!(
            "core v1\ntype t0 = own \"P\" {{ x: u64 }}\ntype t1 = own \"Holder\" {{ b: box t0 }}\npointee p0 = node box t0\npointee p1 = place t0\nsig g0 = () -> ()\nsig g1 = (&view t1, borrow {loan}(place t0)) -> ()\ninst n0 = p@0/m/main [] []\ninst n1 = p@0/m/callee [] []\nfn f0 = n0 g0 {{\n  slot s0 = t1\n  addr a0 = s0 : t1\n  addr a1 = s0 field 0 : ptr p0\n  addr a2 = v2 field 0 : u64\n  addr a3 = v6 : t0\nb0:\n  live s0\n  address a0\n  address a1\n  v0: u64 = const 8\n  v1: u64 = const 16\n  v2: ptr p0, v3: u64 = alloc for box t0 v0 align 8 charge v1\n  v4: ptr p0 = const 0x0\n  v5: bool = ne v2, v4\n  branch v5, b1, b2\nb1:\n  address a2\n  store a2, v0\n  store a1, v2\n  v6: ptr p0 = read a1\n  address a3\n  v7: ptr p1 = pointer a3\n  call f1 g1 (&a0, v7)\n  drop a0 t1\n  dead s0\n  return\nb2:\n  dead s0\n  return\n}}\nfn f1 = n1 g1 extern\n"
        )
    };
    let err = wf_err(&boxed("mut"));
    assert!(
        err.contains("a mut place overlaps argument 0"),
        "got `{err}`"
    );
    admitted(&boxed("view")).unwrap();
    let returned = |anchor: &str| {
        let text = format!(
            "core v1\ntype t0 = own \"P\" {{ x: u64 }}\npointee p0 = place t0\nsig g0 = (&mut t0) -> ()\nsig g1 = (&view t0) -> (borrow(place t0)) in (0)\nsig g2 = (&view t0, borrow mut(place t0)) -> ()\ninst n0 = p@0/m/main [] []\ninst n1 = p@0/m/field [] []\ninst n2 = p@0/m/callee [] []\nfn f0 = n0 g0 {{\n  slot s0 = t0\n  addr a0 = v0 : t0\n  addr a1 = s0 : t0\n  addr a2 = s0 field 0 : u64\nb0(v0: ptr(place t0)):\n  live s0\n  address a0\n  address a1\n  address a2\n  v1: u64 = const 0\n  store a2, v1\n  v2: ptr p0 = call f1 g1 (&{anchor})\n  call f2 g2 (&a0, v2)\n  dead s0\n  return\n}}\nfn f1 = n1 g1 {{\nb0(v0: ptr(place t0)):\n  return v0\n}}\nfn f2 = n2 g2 extern\n"
        );
        wf::specialized_module(&parse(&text).unwrap())
    };
    let err = returned("a0").unwrap_err();
    assert!(
        err.contains("a mut place overlaps argument 0"),
        "got `{err}`"
    );
    returned("a1").unwrap();
    let scoped = |target: &str| {
        format!(
            "core v1\ntype t0 = own \"P\" {{ x: u64 }}\ntype t1 = scoped \"View\" {{ p: ptr p0 }}\npointee p0 = place u64\nsig g0 = (&mut t0) -> ()\nsig g1 = (&mut t0, borrow view(place u64)) -> ()\ninst n0 = p@0/m/main [] []\ninst n1 = p@0/m/callee [] []\nfn f0 = n0 g0 {{\n  slot s0 = t1\n  slot s1 = t0\n  addr a0 = v0 : t0\n  addr a1 = v0 field 0 : u64\n  addr a2 = s0 field 0 : ptr p0\n  addr a3 = s1 field 0 : u64\nb0(v0: ptr(place t0)):\n  live s0\n  live s1\n  address a0\n  address a1\n  address a2\n  address a3\n  v1: u64 = const 0\n  store a3, v1\n  v2: ptr p0 = pointer {target}\n  store a2, v2\n  v3: ptr p0 = read a2\n  call f1 g1 (&a0, v3)\n  dead s1\n  dead s0\n  return\n}}\nfn f1 = n1 g1 extern\n"
        )
    };
    let err = wf_err(&scoped("a1"));
    assert!(
        err.contains("a mut place overlaps argument 1"),
        "got `{err}`"
    );
    admitted(&scoped("a3")).unwrap();
    let lent = |access: &str| {
        format!(
            "core v1\ntype t0 = own \"List\" {{ items: seq u64 }}\nsig g0 = (&view t0, u64) -> ()\ninst n0 = p@0/m/main [] []\nfn f0 = n0 g0 {{\n  slot s0 = t0\n  addr a0 = v0 : t0\n  addr a1 = s0 : t0\n  addr a2 = s0 field 0 seq len : u64\n  addr a3 = s0 field 0 deref index v1 : u64\nb0(v0: ptr(place t0), v1: u64):\n  live s0\n  address a0\n  address a1\n  copy a1, a0, whole lend\n  address a2\n  v2: u64 = read a2\n  v3: bool = lt v1, v2\n  branch v3, b1, b2\nb1:\n  address a3\n{access}  dead s0\n  return\nb2:\n  dead s0\n  return\n}}\n"
        )
    };
    let err = wf_err(&lent("  store a3, v1\n"));
    assert!(err.contains("writes through shared storage"), "got `{err}`");
    admitted(&lent("  v4: u64 = read a3\n")).unwrap();
    let pair = include_str!("view_storage.core");
    let run_pair = |source: &str| {
        let module = parse(source).unwrap();
        eval::run(&module, FuncId(1), &[], u64::MAX).outcome
    };
    let control = pair.replace("  store a3, v6\n", "");
    admitted(&control).unwrap();
    assert_eq!(run_pair(&control), eval::Outcome::Returned(vec![5]));
    assert!(wf_err(pair).contains("writes through shared storage"));
    assert_eq!(run_pair(pair), eval::Outcome::Returned(vec![7]));
    let direct = pair.replace("store a3, v6", "store a2, v6");
    assert!(wf_err(&direct).contains("writes through shared storage"));
    let stop = std::panic::catch_unwind(|| run_pair(&direct)).unwrap_err();
    assert!(
        stop.downcast_ref::<String>()
            .is_some_and(|s| s.contains("a view buffer is written"))
    );
    let indexed = |target: &str| {
        format!(
            "core v1\ntype t0 = own \"E\" {{ w: t2, held: t2 }}\ntype t1 = own \"L\" {{ items: seq t0 }}\ntype t2 = own \"W\" held inbox {{ i: inbox }}\npointee p0 = token inbox\nsig g0 = (&mut t1, u64) -> ()\nsig g1 = (borrow view p0, &mut t2) -> ()\ninst n0 = p@0/m/main [] []\ninst n1 = p@0/m/callee [] []\nfn f0 = n0 g0 {{\n  slot s0 = t2\n  addr a0 = v0 : t1\n  addr a1 = v0 field 0 seq len : u64\n  addr a2 = v0 field 0 deref index v1 field 0 field 0 : ptr p0\n  addr a3 = s0 : t2\n  addr a4 = v0 field 0 deref index v1 {target} : t2\nb0(v0: ptr(place t1), v1: u64):\n  live s0\n  address a0\n  address a1\n  address a3\n  v2: u64 = read a1\n  v3: bool = lt v1, v2\n  branch v3, b1, b2\nb1:\n  address a2\n  v4: ptr p0 = read a2\n  call f1 g1 (v4, &a3)\n  v5: u64 = read a1\n  v6: bool = lt v1, v5\n  branch v6, b3, b2\nb2:\n  dead s0\n  return\nb3:\n  address a4\n  drop a4 t2\n  copy a4, a3, whole move\n  dead s0\n  return\n}}\nfn f1 = n1 g1 extern\n"
        )
    };
    admitted(&indexed("field 1")).unwrap();
    let err = wf_err(&indexed("field 0"));
    assert!(
        err.contains("a mut place overlaps argument 0"),
        "got `{err}`"
    );
}
#[test]
fn roles_hold_or_stop_the_run() {
    let list = "core v1\ntype t0 = own \"List[u8]\" { items: seq u8 }\n";
    let run_eval = |m: &Module, f: u32, args: &[u64]| {
        std::panic::catch_unwind(|| eval::run(m, FuncId(f), args, u64::MAX))
            .map(|r| r.outcome)
            .map_err(|e| {
                e.downcast::<String>()
                    .map_or_else(|_| String::new(), |s| *s)
            })
    };
    let run = |text: &str, f: u32, args: &[u64]| {
        let m = parse(&format!("{list}{text}")).unwrap();
        wf::module(&m).unwrap_or_else(|e| panic!("{e}"));
        run_eval(&m, f, args)
    };
    let aliased_src = format!(
        "{list}sig g0 = () -> ()\ninst n0 = core@1/m/k [] []\nfn f0 = n0 g0 {{\n  slot s0 = t0\n  slot s1 = t0\n  addr a0 = s0 field 0 seq len : u64\n  addr a1 = s0 : t0\n  addr a2 = s1 field 0 seq data : ptr(storage seq u8)\n  addr a3 = v3 index v0 : u8\nb0:\n  live s0\n  live s1\n  v0: u64 = const 8\n  v1: u64 = const 0\n  address a0\n  store a0, v0\n  address a1\n  v2: ptr(place t0) = pointer a1\n  address a2\n  store a2, v2\n  v3: ptr(storage seq u8) = read a2\n  v4: u8 = const 1\n  address a3\n  store a3, v4\n  dead s1\n  dead s0\n  return\n}}\n"
    );
    let aliased = run_eval(&parse(&aliased_src).unwrap(), 0, &[]);
    let stop = aliased.expect_err("a buffer store over a carrier ran to its end");
    assert!(stop.contains("Buffers touches +8..+9"), "{stop}");
    let caller = |sig: &str, call: &str| {
        format!(
            "static d0 = align 1 hex 0000000000000000\nsig g0 = {sig} -> (u64)\nsig g1 = () -> (u64)\ninst n0 = core@1/m/f [] []\ninst n1 = core@1/m/main [] []\n{{f0}}fn f1 = n1 g1 {{\n  slot s0 = t0\n  addr a0 = s0 : t0\nb0:\n  live s0\n  address a0\n  carrier a0 static d0 len 3\n  v0: u64 = {call}\n  drop a0 t0\n  dead s0\n  return v0\n}}\n"
        )
    };
    let views = caller("(&view t0, &view t0)", "call f0 g0 (&a0, &a0)").replace(
        "{f0}",
        "fn f0 = n0 g0 {\n  addr a0 = v0 field 0 seq len : u64\n  addr a1 = v1 field 0 seq len : u64\nb0(v0: ptr(place t0), v1: ptr(place t0)):\n  address a0\n  address a1\n  v2: u64 = read a0\n  v3: u64 = read a1\n  v4: u64 = add v2, v3\n  return v4\n}\n",
    );
    assert_eq!(run(&views, 1, &[]), Ok(eval::Outcome::Returned(vec![6])));
    let reentry = caller("(&mut t0)", "call f0 g0 (&a0)").replace(
        "{f0}",
        "fn f0 = n0 g0 {\n  slot s0 = t0\n  addr a0 = v0 field 0 seq len : u64\n  addr a1 = s0 : t0\nb0(v0: ptr(place t0)):\n  v1: u64 = const 7\n  address a0\n  v2: u64 = read a0\n  v3: bool = eq v2, v1\n  branch v3, b2, b1\nb1:\n  live s0\n  address a1\n  carrier a1 static d0 len 7\n  v4: ptr(place t0) = pointer a1\n  jump b0(v4)\nb2:\n  return v2\n}\n",
    );
    let reentry = parse(&format!("{list}{reentry}")).unwrap();
    let err = wf::module(&reentry).expect_err("an entry back edge cannot rebind a pointer");
    assert!(
        err.contains("an edge into b0 gives pointer parameter v0 v4"),
        "{err}"
    );
    assert_eq!(
        run_eval(&reentry, 1, &[]),
        Ok(eval::Outcome::Returned(vec![7]))
    );
    let moved = run(
        "sig g0 = () -> (u8)\ninst n0 = core@1/m/k [] []\nfn f0 = n0 g0 {\n  slot s0 = t0\n  slot s1 = t0\n  addr a0 = s0 : t0\n  addr a1 = s0 field 0 deref index v0 : u8\n  addr a2 = s1 : t0\n  addr a3 = s1 field 0 seq len : u64\n  addr a4 = s1 field 0 deref index v0 : u8\nb0:\n  live s0\n  live s1\n  v0: u64 = const 0\n  v1: u64 = const 8\n  v2: u64 = const 1\n  v3: ptr(storage seq u8), v4: u64 = alloc for seq u8 capacity v1 align 8 charge v1\n  v5: ptr(storage seq u8) = const 0x0\n  v6: bool = ne v3, v5\n  branch v6, b1, b3\nb1:\n  address a0\n  carrier a0 block v3, v2, v1\n  address a1\n  v7: u8 = const 5\n  store a1, v7\n  address a2\n  copy a2, a0, whole move\n  address a3\n  v8: u64 = read a3\n  v9: bool = lt v0, v8\n  branch v9, b2, b4\nb2:\n  address a4\n  v10: u8 = read a4\n  drop a2 t0\n  dead s1\n  dead s0\n  return v10\nb3:\n  v11: u8 = const 0\n  dead s1\n  dead s0\n  return v11\nb4:\n  v12: u8 = const 0\n  drop a2 t0\n  dead s1\n  dead s0\n  return v12\n}\n",
        0,
        &[],
    );
    assert_eq!(moved, Ok(eval::Outcome::Returned(vec![5])));

    #[derive(Clone, Copy, PartialEq)]
    enum Setup {
        Static,
        Drop,
        Free,
    }
    let two = |head: &str, mid: &str, tail: &str, fail: u32, setup: Setup| {
        let (extra, setup_text, res, fini, fail_text) = match setup {
            Setup::Static => (
                "",
                "  carrier a0 static d0 len 1\n  carrier a1 static d0 len 1\n".to_string(),
                "v3",
                "  drop a0 t0\n  drop a1 t0\n",
                "",
            ),
            Setup::Drop | Setup::Free => (
                "  addr a2 = a0 field 0 deref index v0 : u8\n  addr a3 = a1 field 0 deref index v0 : u8\n",
                "  v3: ptr(storage seq u8), v4: u64 = alloc for seq u8 capacity v1 align 8 charge v1\n  v5: ptr(storage seq u8), v6: u64 = alloc for seq u8 capacity v1 align 8 charge v1\n  v7: ptr(storage seq u8) = const 0x0\n  v8: bool = ne v3, v7\n  v9: bool = ne v5, v7\n  branch v8, b1, b3\nb1:\n  branch v9, b2, b3\nb2:\n  carrier a0 block v3, v2, v1\n  carrier a1 block v5, v2, v1\n  v10: u8 = const 5\n  v11: u8 = const 6\n  address a2\n  store a2, v10\n  address a3\n  store a3, v11\n".to_string(),
                "v12",
                if setup == Setup::Drop {
                    "  drop a0 t0\n  drop a1 t0\n"
                } else {
                    "  free v3 charge v1\n  free v5 charge v1\n"
                },
                "b3:\n  v13: u8 = const 0\n  dead s1\n  dead s0\n  return v13\n",
            ),
        };
        format!(
            "static d0 = align 1 hex 05\nsig g0 = (&mut t0, &mut t0) -> (u8)\nsig g1 = () -> (u8)\nsig g2 = (&mut t0, &mut t0) -> ()\ninst n0 = core@1/m/f [] []\ninst n1 = core@1/m/main [] []\ninst n2 = core@1/m/swap [] []\n\
             fn f0 = n0 g0 {{\n  addr a0 = v0 field 0 seq len : u64\n  addr a1 = v1 field 0 seq len : u64\n  addr a2 = v0 field 0 deref index v2 : u8\n  addr a3 = v1 field 0 deref index v2 : u8\n{head}b0(v0: ptr(place t0), v1: ptr(place t0)):\n  v2: u64 = const 0\n  address a0\n  address a1\n  v3: u64 = read a0\n  v4: bool = lt v2, v3\n  branch v4, b1, b{fail}\nb1:\n  address a2\n  v5: u8 = read a2\n{mid}{tail}}}\n\
             fn f1 = n1 g1 {{\n  slot s0 = t0\n  slot s1 = t0\n  addr a0 = s0 : t0\n  addr a1 = s1 : t0\n{extra}b0:\n  live s0\n  live s1\n  v0: u64 = const 0\n  v1: u64 = const 8\n  v2: u64 = const 1\n  address a0\n  address a1\n{setup_text}  {res}: u8 = call f0 g0 (&a0, &a1)\n{fini}  dead s1\n  dead s0\n  return {res}\n{fail_text}}}\n\
             fn f2 = n2 g2 {{\n  slot s0 = t0\n  addr a0 = s0 : t0\n  addr a1 = v0 : t0\n  addr a2 = v1 : t0\nb0(v0: ptr(place t0), v1: ptr(place t0)):\n  live s0\n  address a0\n  address a1\n  address a2\n  copy a0, a1, whole move\n  copy a1, a2, whole move\n  copy a2, a0, whole move\n  dead s0\n  return\n}}\n"
        )
    };
    let sum = |v: u32, b: u32| {
        let (w, x, y, z, e) = (v + 1, v + 2, v + 3, v + 4, b + 1);
        format!(
            "  v{v}: u64 = read a1\n  v{w}: bool = lt v2, v{v}\n  branch v{w}, b{b}, b{e}\nb{b}:\n  address a3\n  v{x}: u8 = read a3\n  v{y}: u8 = add v5, v{x}\n  return v{y}\nb{e}:\n  v{z}: u8 = const 0\n  return v{z}\n"
        )
    };
    let whole = "  addr a4 = v0 : t0\n  addr a5 = v1 : t0\n";
    let text = two("", "", &sum(6, 2), 3, Setup::Static);
    assert_eq!(run(&text, 1, &[]), Ok(eval::Outcome::Returned(vec![10])));
    let m = parse(&format!("{list}{text}")).unwrap();
    let r = roles::Facts::new(&m).roles(&m, FuncId(0));
    assert_eq!(
        (r[2], r[3]),
        (
            Some(roles::Role::Buffer(roles::Root::Param(0))),
            Some(roles::Role::Buffer(roles::Root::Param(1)))
        )
    );
    let swap_text = two(
        whole,
        "  address a4\n  address a5\n  call f2 g2 (&a4, &a5)\n",
        &sum(6, 2),
        3,
        Setup::Drop,
    );
    assert_eq!(
        run(&swap_text, 1, &[]),
        Ok(eval::Outcome::Returned(vec![10]))
    );
    let m = parse(&format!("{list}{swap_text}")).unwrap();
    let facts = roles::Facts::new(&m);
    assert_eq!(
        (facts.sealed(FuncId(0), 0), facts.place_blind(FuncId(0), 0)),
        (false, true),
        "the swap's caller"
    );
    let external = swap_text.replace("call f2 g2", "call f3 g2")
        + "inst n3 = core@1/m/elsewhere [] []\nfn f3 = n3 g2 extern\n";
    let m = parse(&format!("{list}{external}")).unwrap();
    let facts = roles::Facts::new(&m);
    assert_eq!(
        (facts.sealed(FuncId(0), 0), facts.place_blind(FuncId(0), 0)),
        (false, false),
        "a lend to an external callee"
    );
    let text = two(
        whole,
        "  v6: u8 = const 0\n  v7: bool = eq v5, v6\n  branch v7, b3, b2\nb2:\n  v8: u8 = const 1\n  v9: u8 = sub v5, v8\n  store a2, v9\n  address a4\n  address a5\n  v10: u8 = call f0 g0 (&a4, &a5)\n  return v10\nb3:\n",
        &sum(11, 4),
        5,
        Setup::Drop,
    );
    assert_eq!(run(&text, 1, &[]), Ok(eval::Outcome::Returned(vec![6])));
    let m = parse(&format!("{list}{text}")).unwrap();
    let facts = roles::Facts::new(&m);
    let r = facts.roles(&m, FuncId(0));
    assert_eq!(
        (r[2], r[3]),
        (
            Some(roles::Role::Buffer(roles::Root::Param(0))),
            Some(roles::Role::Buffer(roles::Root::Param(1)))
        ),
        "a lend to a sealed callee"
    );
    assert!(facts.place_blind(FuncId(0), 0), "a lend to a blind callee");
    let text = two(
        whole,
        "  address a4\n  address a5\n  v6: ptr(place t0) = pointer a4\n  v7: ptr(place t0) = pointer a5\n  v8: bool = eq v6, v7\n",
        &sum(9, 2),
        3,
        Setup::Static,
    );
    let m = parse(&format!("{list}{text}")).unwrap();
    let facts = roles::Facts::new(&m);
    assert_eq!(
        (
            facts.place_blind(FuncId(0), 0),
            facts.place_blind(FuncId(0), 1)
        ),
        (false, false),
        "a compared place"
    );
    assert!(
        facts.sealed(FuncId(0), 0),
        "a comparison does not move a buffer"
    );
    let copied = two(
        whole,
        "  address a4\n  address a5\n  drop a5 t0\n  copy a5, a4, whole move\n  carrier a4 empty\n",
        &sum(6, 2),
        3,
        Setup::Drop,
    );
    assert_eq!(run(&copied, 1, &[]), Ok(eval::Outcome::Returned(vec![10])));
    let unchecked = |text: &str| {
        let m = parse(&format!("{list}{text}")).unwrap();
        let err = wf::module(&m).expect_err("a raw data-word store");
        assert!(
            err.contains("carrier data and cap words are written only by carrier or grow"),
            "{err}"
        );
        run_eval(&m, 1, &[])
    };
    let data = "  addr a4 = v0 field 0 seq data : ptr(storage seq u8)\n  addr a5 = v1 field 0 seq data : ptr(storage seq u8)\n";
    let escaped = two(
        data,
        "  address a4\n  address a5\n  v6: ptr(storage seq u8) = read a4\n  store a5, v6\n",
        &sum(7, 2),
        3,
        Setup::Free,
    );
    assert_eq!(unchecked(&escaped), Ok(eval::Outcome::Returned(vec![10])));
    let shared = two(
        data,
        "  v6: u64 = const 8\n  v7: ptr(storage seq u8), v8: u64 = alloc for seq u8 capacity v6 align 8 charge v6\n  address a4\n  address a5\n  store a4, v7\n  store a5, v7\n  address a2\n  v9: u8 = const 7\n  store a2, v9\n",
        "  v10: u64 = read a1\n  v11: bool = lt v2, v10\n  branch v11, b2, b3\nb2:\n  address a3\n  v12: u8 = read a3\n  free v7 charge v6\n  v13: u8 = add v5, v12\n  return v13\nb3:\n  v14: u8 = const 0\n  return v14\n",
        3,
        Setup::Free,
    );
    assert_eq!(unchecked(&shared), Ok(eval::Outcome::Returned(vec![12])));
}
#[test]
fn view_buffer_roles_ignore_the_instance_package() {
    for package in ["p@0", "core@1"] {
        let ir = format!(
            "core v1
type t0 = own \"List[u8]\" {{ items: seq u8 }}
sig g0 = (&view t0) -> (u8)
inst n0 = {package}/m/read_slot [] []
fn f0 = n0 g0 {{
  addr a0 = v0 field 0 seq len : u64
  addr a1 = v0 field 0 deref index v1 : u8
b0(v0: ptr(place t0)):
  v1: u64 = const 0
  address a0
  v2: u64 = read a0
  v3: bool = lt v1, v2
  branch v3, b1, b2
b1:
  address a1
  v4: u8 = read a1
  return v4
b2:
  v5: u8 = const 0
  return v5
}}\n"
        );
        let module = parse(&ir).unwrap();
        wf::module(&module).unwrap();
        let roles = roles::Facts::new(&module).roles(&module, FuncId(0));
        assert_eq!(roles[1], Some(roles::Role::ViewBuffers), "{package}");
    }
}
