mod admission;
mod aliasing;
mod constant;
mod flat;
mod grow;
mod planner;
mod secret;

use crate as eval;
use hirsel_core_ir::text::{parse, print};
use hirsel_core_ir::*;

const SAMPLES: &[(&str, &str)] = &[
    (
        "arith",
        include_str!("../../hirsel-core-ir/samples/arith.core"),
    ),
    (
        "compare-convert",
        include_str!("../../hirsel-core-ir/samples/compare-convert.core"),
    ),
    (
        "control",
        include_str!("../../hirsel-core-ir/samples/control.core"),
    ),
    (
        "slots",
        include_str!("../../hirsel-core-ir/samples/slots.core"),
    ),
    (
        "calls",
        include_str!("../../hirsel-core-ir/samples/calls.core"),
    ),
    (
        "failure",
        include_str!("../../hirsel-core-ir/samples/failure.core"),
    ),
    (
        "cleanup",
        include_str!("../../hirsel-core-ir/samples/cleanup.core"),
    ),
    (
        "admission",
        include_str!("../../hirsel-core-ir/samples/admission.core"),
    ),
    (
        "box-chain",
        include_str!("../../hirsel-core-ir/samples/box-chain.core"),
    ),
    (
        "closure-chain",
        include_str!("../../hirsel-core-ir/samples/closure-chain.core"),
    ),
    (
        "finalizer-chain",
        include_str!("../../hirsel-core-ir/samples/finalizer-chain.core"),
    ),
    (
        "seq-chain",
        include_str!("../../hirsel-core-ir/samples/seq-chain.core"),
    ),
    (
        "seq-box-chain",
        include_str!("../../hirsel-core-ir/samples/seq-box-chain.core"),
    ),
    (
        "resource-chain",
        include_str!("../../hirsel-core-ir/samples/resource-chain.core"),
    ),
    (
        "receiver-chain",
        include_str!("../../hirsel-core-ir/samples/receiver-chain.core"),
    ),
    (
        "counted",
        include_str!("../../hirsel-core-ir/samples/counted.core"),
    ),
    (
        "counted-frames",
        include_str!("../../hirsel-core-ir/samples/counted-frames.core"),
    ),
    (
        "custody",
        include_str!("../../hirsel-core-ir/samples/custody.core"),
    ),
    (
        "variants",
        include_str!("../../hirsel-core-ir/samples/variants.core"),
    ),
    (
        "sequences",
        include_str!("../../hirsel-core-ir/samples/sequences.core"),
    ),
    (
        "strings",
        include_str!("../../hirsel-core-ir/samples/strings.core"),
    ),
    (
        "providers",
        include_str!("../../hirsel-core-ir/samples/providers.core"),
    ),
    (
        "clone-locator",
        include_str!("../../hirsel-core-ir/samples/clone-locator.core"),
    ),
    (
        "region-text",
        include_str!("../../hirsel-core-ir/samples/region-text.core"),
    ),
    (
        "stable-keys",
        include_str!("../../hirsel-core-ir/samples/stable-keys.core"),
    ),
    (
        "scalar-rows",
        include_str!("../../hirsel-core-ir/samples/scalar-rows.core"),
    ),
    (
        "finalizer",
        include_str!("../../hirsel-core-ir/samples/finalizer.core"),
    ),
    (
        "isolate",
        include_str!("../../hirsel-core-ir/samples/isolate.core"),
    ),
    ("log", include_str!("../../hirsel-core-ir/samples/log.core")),
    (
        "steps",
        include_str!("../../hirsel-core-ir/samples/steps.core"),
    ),
    (
        "int-widths",
        include_str!("../../hirsel-core-ir/samples/int-widths.core"),
    ),
    (
        "packet-pointers",
        include_str!("../../hirsel-core-ir/samples/packet-pointers.core"),
    ),
    (
        "zeroed",
        include_str!("../../hirsel-core-ir/samples/zeroed.core"),
    ),
];

fn load(name: &str, text: &str) -> Module {
    parse(text).unwrap_or_else(|e| panic!("{name}: line {}: {}", e.line, e.message))
}

fn launch_module() -> Module {
    let module = load(
        "launch",
        "core v1\nsig g0 = () -> (u64, u64, u64)\nsig g1 = (u64, u64) -> (u64)\ninst n0 = app@1/main/launch [] []\nfn f0 = n0 g0 {\nb0:\n v0:u64=const 0\n v1:u64=const 1\n v2:u64=const 2\n v3:u64=call rt.launch_word g1 (v0,v0)\n v4:u64=call rt.launch_word g1 (v1,v0)\n v5:u64=call rt.launch_word g1 (v2,v0)\n return v3,v4,v5\n}\n",
    );
    wf::module(&module).unwrap();
    module
}

#[test]
fn evaluator_identity_unavailable() {
    let module = launch_module();
    let source = hirsel_core_ids::launch::Metadata::source("test", 73, false);
    assert_eq!(
        eval::run_launch(&module, FuncId(0), &[], 4096, &[], &source).outcome,
        eval::Outcome::Returned(vec![73, 0, 0])
    );
    let missing = std::env::temp_dir().join(format!("hirsel-eval-missing-{}", std::process::id()));
    let unreadable = hirsel_core_ids::launch::Metadata::artifact(&missing, "test", 73, false);
    assert_eq!(
        eval::run_launch(&module, FuncId(0), &[], 4096, &[], &unreadable).outcome,
        eval::Outcome::Returned(vec![73, 0, 0])
    );
}

#[test]
fn evaluator_identity_stable() {
    let module = launch_module();
    let path = std::env::temp_dir().join(format!("hirsel-eval-image-{}", std::process::id()));
    std::fs::write(&path, b"abc").unwrap();
    let artifact = hirsel_core_ids::launch::Metadata::artifact(&path, "test", 73, false);
    std::fs::write(&path, b"replacement image").unwrap();
    assert_eq!(
        eval::run_launch(&module, FuncId(0), &[], 4096, &[], &artifact).outcome,
        eval::Outcome::Returned(vec![73, 32, 0xba])
    );
    let loaded = hirsel_core_ids::launch::Metadata::loaded(b"abc", "test", 73, false);
    assert_eq!(loaded.digest(), artifact.digest());
    std::fs::remove_file(path).unwrap();
    let embedded = hirsel_core_ids::launch::Metadata::embedded(Some([42; 32]), "test", 419, true);
    assert_eq!(
        eval::run_launch(&module, FuncId(0), &[], 4096, &[], &embedded).outcome,
        eval::Outcome::Returned(vec![419, 32, 42])
    );
}

#[test]
fn staged_compiler_socket_operations_refuse_in_the_evaluator() {
    let source = r#"core v1
type t0 = own "Bytes" { data: seq u8 }
sig g0 = (u64) -> (u64, u8, u32, u64)
sig g1 = (u64, u64, borrow view(place t0), borrow view(place t0)) -> (u64, u8, u32, u64)
inst n0 = app@1/main/pair [] []
inst n1 = app@1/main/check [] []
fn f0 = n0 g0 {
b0(v0: u64):
 v1: u64, v2: u8, v3: u32, v4: u64 = call rt.compiler_library_pipe g0 (v0) fail b1
 return v1,v2,v3,v4
b1:
 propagate
}
fn f1 = n1 g1 {
b0(v0: u64,v1: u64,v2: ptr(place t0),v3: ptr(place t0)):
 v4: u64, v5: u8, v6: u32, v7: u64 = call rt.compiler_check_library_input g1 (v0,v1,v2,v3) fail b1
 return v4,v5,v6,v7
b1:
 propagate
}
"#;
    let module = load("staged compiler socket refusal", source);
    wf::module(&module).unwrap();
    assert_eq!(
        eval::run(&module, FuncId(0), &[0], 4096).outcome,
        eval::Outcome::Returned(vec![0, 8, 0, 0])
    );
    assert_eq!(
        eval::run(&module, FuncId(1), &[0, 0, 0, 0], 4096).outcome,
        eval::Outcome::Returned(vec![9, 0, 0, 0])
    );
}

#[test]
fn host_return_place_and_instruction_allowance() {
    let module = load(
        "host destination",
        "core v1\ntype t0 = own \"Out\" { word: u64 }\nsig g0 = () -> () dest t0\ninst n0 = app@1/main/result [] []\nfn f0 = n0 g0 {\n addr a0 = v0 : t0\n addr a1 = a0 field 0 : u64\nb0(v0: ptr(place t0)):\n address a0\n address a1\n v1: u64 = const 73\n store a1, v1\n return\n}\n",
    );
    wf::module(&module).unwrap();
    let mut destination = [0; 8];
    let (report, checked) = eval::run_nans_into(
        &module,
        FuncId(0),
        &[],
        0,
        eval::Nans::Scrambled,
        Some(&mut destination),
        100,
        &eval::Revisions::new(),
    );
    assert_eq!(report.outcome, eval::Outcome::Returned(vec![]));
    assert_eq!(u64::from_le_bytes(destination), 73);
    assert_eq!(report.used, 0);
    assert_eq!(checked.instructions, 5);
    let looping = load(
        "budget",
        "core v1\nsig g0 = () -> ()\ninst n0 = app@1/main/looping [] []\nfn f0 = n0 g0 {\nb0:\n jump b0\n}\n",
    );
    let err = wf::module(&looping).expect_err("an unmetered loop must fail admission");
    assert!(err.contains("cycle without a metering charge"), "{err}");
    let fault = std::panic::catch_unwind(|| {
        eval::run_nans_into(
            &looping,
            FuncId(0),
            &[],
            0,
            eval::Nans::Canonical,
            None,
            3,
            &eval::Revisions::new(),
        )
    })
    .err()
    .expect("the explicit allowance stops an empty loop");
    assert_eq!(
        fault.downcast_ref::<&str>().copied(),
        Some("evaluator instruction budget exhausted")
    );
}

#[test]
fn samples_behave_as_derived_by_hand() {
    for (name, text) in SAMPLES {
        let mut runs = 0;
        let m = load(name, text);
        let specialized = planner::plan(&m);
        for line in text.lines() {
            let Some(run) = line.strip_prefix("; run") else {
                continue;
            };
            let (head, run) = run.split_once(':').unwrap();
            let (head, argv) = match head.split_once("args") {
                Some((h, a)) => (h, a.split_whitespace().collect()),
                None => (head, Vec::new()),
            };
            let budget = head.trim().strip_prefix("budget").map(|n| n.trim());
            let (head, injection) = match head.split_once("refuse") {
                Some((h, k)) => {
                    let k = k.trim();
                    let later = k.ends_with('+');
                    (
                        h,
                        Some((k.trim_end_matches('+').parse::<usize>().unwrap(), later)),
                    )
                }
                None => (head, None),
            };
            let limit = match head.trim().strip_prefix("limit") {
                Some(n) => n.trim().parse().unwrap(),
                None => u64::MAX,
            };
            let run = run.split(';').next().unwrap().trim();
            let (call, expected) = run.split_once("->").unwrap();
            let mut parts = expected.split('|');
            let expected = parts.next().unwrap();
            let (f, args) = call.trim().trim_end_matches(')').split_once('(').unwrap();
            let f = FuncId(f.trim_start_matches('f').parse().unwrap());
            let sig = &m.signatures[m.functions[f.index()].signature.index()];
            let args: Vec<u64> = args
                .split(',')
                .filter(|a| !a.trim().is_empty())
                .zip(&sig.params)
                .map(|(a, p)| {
                    eval::scalar(
                        p.word(|_| panic!("by-address arguments are FORM v1")),
                        a.trim(),
                    )
                })
                .collect();
            if let Some(head) = head.trim().strip_prefix("constant") {
                let checks: Vec<&str> = parts.collect();
                constant::run(
                    &format!("{name}: {run}"),
                    &m,
                    f,
                    &args,
                    head,
                    expected,
                    &checks,
                );
                runs += 1;
                continue;
            }
            if let Some(budget) = budget {
                flat::budget(name, run, &m, f, &args, budget.parse().unwrap(), expected);
                runs += 1;
                continue;
            }
            let execute = |module: &Module| match injection {
                Some(_) => {
                    assert!(argv.is_empty(), "{name}: refuse with args");
                    eval::run_injected(module, f, &args, limit, injection)
                }
                None => eval::run_args(module, f, &args, limit, &argv),
            };
            let got = execute(&m);
            planner::agree(name, run, &got, &execute(&specialized));
            let want = outcome(&sig.results, expected, |stop| {
                &*Box::leak(stop.to_owned().into_boxed_str())
            });
            assert_eq!(got.outcome, want, "{name}: {run}");
            if injection.is_none() && argv.is_empty() {
                let prepared = eval::PureModule::new(&m);
                let pure = |checks, engine| {
                    let input = eval::PureInput {
                        limit,
                        checks,
                        engine,
                        map_hash_key: Some([0x5a; 16]),
                        ..eval::PureInput::default()
                    };
                    eval::run_pure(&prepared, f, &args, input)
                };
                let tree = pure(false, eval::Engine::Tree);
                if !matches!(
                    tree.outcome,
                    eval::Outcome::Stopped(
                        eval::PureStop::WorldOperation | eval::PureStop::WorldHandle
                    )
                ) {
                    assert_eq!(
                        tree.outcome,
                        outcome(&sig.results, expected, pure_stop),
                        "{name}: {run}: pure"
                    );
                    assert_eq!(tree.used, got.used, "{name}: {run}: pure used");
                }
                for checks in [false, true] {
                    let tree = if checks {
                        pure(true, eval::Engine::Tree)
                    } else {
                        pure(false, eval::Engine::Tree)
                    };
                    let flat = pure(checks, eval::Engine::Flat);
                    let what = format!("{name}: {run}: flat (checks {checks})");
                    assert_eq!(flat.outcome, tree.outcome, "{what}");
                    if !tree.chain.iter().any(|cause| cause.starts_with("Stack")) {
                        let facts = |r: &eval::PureRun| {
                            (
                                r.used,
                                r.peak_reserved,
                                r.steps,
                                r.instructions,
                                r.chain.clone(),
                                r.destination.clone(),
                            )
                        };
                        assert_eq!(facts(&flat), facts(&tree), "{what}");
                    }
                }
            }
            for part in parts {
                let (key, value) = part.trim().split_once(' ').unwrap();
                match key {
                    "used" => assert_eq!(
                        got.used,
                        value.parse::<u64>().unwrap(),
                        "{name}: {run}: used"
                    ),
                    "trace" => {
                        let want: Vec<u64> = value
                            .split(',')
                            .map(|v| v.trim().parse().unwrap())
                            .collect();
                        assert_eq!(got.trace, want, "{name}: {run}: trace");
                    }
                    "out" | "err" => {
                        let want = value.replace("\\n", "\n");
                        let got = if key == "out" {
                            &got.stdout
                        } else {
                            &got.stderr
                        };
                        assert_eq!(String::from_utf8_lossy(got), want, "{name}: {run}: {key}");
                    }
                    k => panic!("unknown run check `{k}`"),
                }
            }
            runs += 1;
        }
        assert!(runs > 0, "{name} has no run lines");
    }
}

fn outcome<S>(types: &[Result_], expected: &str, stop: impl Fn(&str) -> S) -> eval::Outcome<S> {
    match expected.trim() {
        e if e.starts_with("stop") => eval::Outcome::Stopped(stop(e["stop".len()..].trim())),
        e if e.starts_with("fail") => eval::Outcome::Failed(
            e["fail".len()..]
                .split(',')
                .map(|c| c.trim().to_owned())
                .filter(|c| !c.is_empty())
                .collect(),
        ),
        e => eval::Outcome::Returned(
            e.split(',')
                .zip(types)
                .map(|(v, t)| eval::scalar(t.ty(), v.trim()))
                .collect(),
        ),
    }
}

fn pure_stop(name: &str) -> eval::PureStop {
    match name {
        "Null" => eval::PureStop::Null,
        other => panic!("no pure run stop `{other}` in a run row"),
    }
}

#[test]
fn failure_sites_follow_the_contract() {
    let m = load(
        "sites",
        "core v1\nitem i0 = p@0/m/user\nitem i1 = core@1/m/k\nsig g0 = (u64) -> (u64)\ninst n0 = core@1/m/k [] []\ninst n1 = p@0/m/user [] []\ninst n2 = p@0/m/check [] []\nfn f0 = n0 g0 {\nb0(v0: u64):\n  v1: u64 = const 1\n  v2: u64 = add v0, v1 at i1 5..10\n  return v2\n}\nfn f1 = n1 g0 {\nb0(v0: u64):\n  v1: u64 = call f0 g0 (v0) at i0 20..30\n  return v1\n}\nfn f2 = n2 g0 {\nb0(v0: u64):\n  v1: u64 = const 0 at i0 50..55\n  v2: bool = eq v0, v1 at i0 60..65\n  branch v2, b1, b2\nb1:\n  v3: u64 = const 1 at i0 70..75\n  raise unwrap at i0 40..45\nb2:\n  return v0\n}\ninst n3 = p@0/m/helper [] []\ninst n4 = p@0/m/user.$glue [] []\nfn f3 = n3 g0 {\nb0(v0: u64):\n  v1: u64 = const 1\n  v2: u64 = add v0, v1\n  return v2\n}\nfn f4 = n1 g0 {\nb0(v0: u64):\n  v1: u64 = call f3 g0 (v0) at i0 80..90\n  return v1\n}\nfn f5 = n4 g0 {\nb0(v0: u64):\n  v1: u64 = const 1\n  v2: u64 = add v0, v1\n  return v2\n}\nfn f6 = n1 g0 {\nb0(v0: u64):\n  v1: u64 = call f5 g0 (v0) at i0 90..95\n  return v1\n}\n",
    );
    let at = |start, end| {
        Some(Anchor {
            item: ItemId(0),
            start,
            end,
        })
    };
    let site = |f: u32, x: u64| eval::run(&m, FuncId(f), &[x], u64::MAX).sites;
    assert_eq!(
        site(1, u64::MAX),
        vec![at(20, 30)],
        "core op: the user call"
    );
    assert_eq!(site(0, u64::MAX), vec![None], "core with no user caller");
    assert_eq!(site(2, 0), vec![at(40, 45)], "raise: its block's anchor");
    assert_eq!(
        site(6, u64::MAX),
        vec![at(90, 95)],
        "generated glue: the user call"
    );
    let stop = std::panic::catch_unwind(|| site(4, u64::MAX))
        .err()
        .map(|e| match e.downcast::<String>() {
            Ok(s) => *s,
            Err(e) => e
                .downcast::<&str>()
                .map_or_else(|_| String::new(), |s| s.to_string()),
        });
    assert!(
        stop.as_deref()
            .is_some_and(|s| s.contains("does not inherit its caller's site")),
        "an unanchored failure in a user body falls back to its caller: {stop:?}"
    );
    let user_core = print(&m).replacen("fn f0 = n0 g0", "fn f0 = n2 g0", 1);
    let e = wf::module(&parse(&user_core).unwrap()).unwrap_err();
    assert!(e.contains("f0: a failure point anchored in core"), "{e}");
}

#[test]
fn allocation_overflow_refuses_at_maximum_limit() {
    let source = "core v1\nsig g0 = (bool, u64) -> (bool, u64)\ninst n0 = p@1/m/alloc [] []\nfn f0 = n0 g0 {\nb0(v0: bool, v1: u64):\n  v2: u64 = const 8\n  v3: ptr(storage seq u8), v4: u64 = alloc for seq u8 capacity v2 align 8 charge v1 overflow v0\n  v5: ptr(storage seq u8) = const 0x0\n  v6: bool = ne v3, v5\n  branch v6, b1, b2\nb1:\n  free v3 charge v1\n  jump b2\nb2:\n  return v6, v4\n}\n";
    let module = parse(source).unwrap();
    wf::module(&module).unwrap();
    assert_eq!(parse(&print(&module)).unwrap(), module);
    for (args, expected) in [
        ([1, 0], vec![0, u64::MAX]),
        ([1, u64::MAX], vec![0, u64::MAX]),
        ([0, 8], vec![1, 0]),
    ] {
        let report = eval::run(&module, FuncId(0), &args, u64::MAX);
        assert_eq!(report.outcome, eval::Outcome::Returned(expected));
    }
}

#[test]
fn an_alloc_names_the_edge_that_cleans_it() {
    let module = |node: &str, leaf: &str, node_ty: &str, leaf_ty: &str| {
        format!(
            "core v1\ntype t0 = own \"Leaf\" {{ x: u64 }}\ntype t1 = own \"Node\" {{ b: box t0 }}\ntype t2 = own \"Top\" {{ n: box t1 }}\nsig g0 = () -> (u64)\ninst n0 = p@0/m/main [] []\nfn f0 = n0 g0 {{\n  slot s0 = t2\n  addr a0 = s0 field 0 : ptr(node box t1)\n  addr a1 = v2 field 0 : ptr(node box t0)\n  addr a2 = s0 : t2\nb0:\n  live s0\n  v0: u64 = const 0\n  v1: u64 = const 8\n  v2: {node_ty}, v3: u64 = alloc {node} v1 align 8 charge v1\n  v4: {leaf_ty}, v5: u64 = alloc {leaf} v1 align 8 charge v1\n  address a0\n  address a1\n  address a2\n  store a1, v4\n  store a0, v2\n  drop a2 t2\n  dead s0\n  return v0\n}}\n"
        )
    };
    let run = |text: &str, check_wf: bool| {
        let m = load("terminal", text);
        if check_wf {
            wf::module(&m).unwrap();
        }
        std::panic::catch_unwind(|| eval::run(&m, FuncId(0), &[], u64::MAX))
            .map(|r| r.used)
            .map_err(|e| {
                e.downcast::<String>()
                    .map_or_else(|_| String::new(), |s| *s)
            })
    };
    assert_eq!(
        run(
            &module(
                "for box t1",
                "for box t0",
                "ptr(node box t1)",
                "ptr(node box t0)",
            ),
            true,
        ),
        Ok(0)
    );
    for (node, leaf, node_ty, leaf_ty) in [
        (
            "for box t0",
            "for box t0",
            "ptr(node box t0)",
            "ptr(node box t0)",
        ),
        (
            "for box t1",
            "for box t1",
            "ptr(node box t1)",
            "ptr(node box t1)",
        ),
    ] {
        let err = run(&module(node, leaf, node_ty, leaf_ty), false).unwrap_err();
        assert!(err.contains("its edge"), "{node}/{leaf}: {err}");
    }
}

#[test]
fn a_frame_slot_ends_with_its_activation() {
    let m = load(
        "frame",
        "core v1\nsig g0 = () -> (u64)\nsig g1 = () -> (own(place u64))\ninst n0 = p@0/m/main [] []\ninst n1 = p@0/m/leak [] []\nfn f0 = n0 g0 {\n  addr a0 = v0 : u64\nb0:\n  v0: ptr(place u64) = call f1 g1 ()\n  address a0\n  v1: u64 = read a0\n  return v1\n}\nfn f1 = n1 g1 {\n  slot s0 = u64\n  addr a0 = s0 : u64\nb0:\n  live s0\n  v0: u64 = const 7\n  address a0\n  store a0, v0\n  v1: ptr(place u64) = pointer a0\n  return v1\n}\n",
    );
    let err = wf::module(&m).expect_err("a frame pointer cannot escape by return");
    assert!(
        err.contains("returns a pointer into local slot s0"),
        "{err}"
    );
    let fault = std::panic::catch_unwind(|| eval::run(&m, FuncId(0), &[], u64::MAX))
        .err()
        .expect("a stale frame pointer must fault");
    let err = fault
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| fault.downcast_ref::<&str>().copied())
        .unwrap();
    assert!(err.contains("use of a freed block"), "{err}");
}

#[test]
fn retired_blocks_keep_stale_read_write_and_free_faults() {
    for (operation, refused, expected, region) in [
        (
            "v11: u8 = read a1",
            "reads a word that may hold a stale borrow",
            "use of a freed block",
            true,
        ),
        (
            "store a1, v8",
            "writes through a word that may hold a stale borrow",
            "use of a freed block",
            true,
        ),
        (
            "free v1 charge v0",
            "consumed where it may be consumed already",
            "free of a non-block",
            false,
        ),
    ] {
        let (kind, allocate, retire, init, cleanup) = if region {
            (
                "mut",
                "v9: ptr(token region) = region_open\n  v1: ptr(storage seq u8), v2: u64, v10: u64 = alloc region v0 align 8 charge v0 in v9",
                "region_close v9",
                "store a1, v8",
                "region_close v9",
            )
        } else {
            (
                "view",
                "v1: ptr(storage seq u8), v2: u64 = alloc for seq u8 capacity v0 align 8 charge v0",
                "free v1 charge v0",
                "",
                "",
            )
        };
        let source = format!(
            r#"core v1
type t0 = scoped "Span" {{ data: {kind} seq u8 }}
sig g0 = () -> ()
inst n0 = core@1/m/probe [] []
fn f0 = n0 g0 {{
  slot s0 = t0
  addr a0 = s0 : t0
  addr a1 = a0 field 0 deref index v5 : u8
b0:
  live s0
  v0: u64 = const 8
  v5: u64 = const 0
  {allocate}
  v6: ptr(storage seq u8) = const 0x0
  v7: bool = ne v1, v6
  branch v7, b1, b2
b1:
  address a0
  carrier a0 block v1, v0, v0
  address a1
  v8: u8 = const 1
  {init}
  {retire}
  v3: ptr(storage seq u8), v4: u64 = alloc for seq u8 capacity v0 align 8 charge v0
  {operation}
  free v3 charge v0
  dead s0
  return
b2:
  {cleanup}
  dead s0
  return
}}
"#
        );
        let module = load("retired", &source);
        let err = wf::module(&module).expect_err(operation);
        assert!(err.contains(refused), "{err}");
        let fault = std::panic::catch_unwind(|| eval::run(&module, FuncId(0), &[], 8))
            .err()
            .expect("a stale pointer must fault");
        let message = fault
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| fault.downcast_ref::<String>().map(String::as_str))
            .unwrap();
        assert_eq!(message, expected, "{operation}");
    }
}

#[test]
fn scrambled_nans_reach_a_pun_but_not_reinterpret() {
    let m = parse(
        "core v1\ntype t0 = scoped \"Blob\" { data: mut seq u8 }\nsig g0 = (u64) -> (u64, u64)\ninst n0 = p@0/m/pun [] []\nfn f0 = n0 g0 {\n  slot s0 = t0\n  addr a0 = s0 : t0\n  addr a1 = a0 field 0 deref byte v9 : f64\n  addr a2 = a0 field 0 deref byte v9 : u64\nb0(v0: u64):\n  live s0\n  v1: u64 = const 8\n  v12: ptr(token region) = region_open\n  v2: ptr(storage seq u8), v3: u64, v13: u64 = alloc region v1 align 8 charge v1 in v12\n  v9: u64 = const 0\n  v10: ptr(storage seq u8) = const 0x0\n  v11: bool = ne v2, v10\n  branch v11, b1, b2\nb1:\n  address a0\n  carrier a0 block v2, v1, v1\n  address a1\n  v4: f64 = reinterpret v0\n  v5: f64 = sub v4, v4\n  store a1, v5\n  address a2\n  v6: u64 = read a2\n  v7: f64 = read a1\n  v8: u64 = reinterpret v7\n  region_close v12\n  dead s0\n  return v6, v8\nb2:\n  region_close v12\n  dead s0\n  return v3, v3\n}\n",
    )
    .unwrap();
    wf::module(&m).unwrap();
    const CANONICAL: u64 = 0x7ff8_0000_0000_0000;
    let run = |nans| match eval::run_nans(&m, FuncId(0), &[0x7ff0_0000_0000_0000], 64, nans)
        .0
        .outcome
    {
        eval::Outcome::Returned(xs) => (xs[0], xs[1]),
        other => panic!("{other:?}"),
    };
    assert_eq!(run(eval::Nans::Canonical), (CANONICAL, CANONICAL));
    let (pun, observed) = run(eval::Nans::Scrambled);
    assert!(f64::from_bits(pun).is_nan() && pun != CANONICAL, "{pun:#x}");
    assert_eq!(observed, CANONICAL);
}

#[test]
fn evaluator_stack_reserve_stops_without_cleanup() {
    let module = load(
        "task stack",
        r#"
core v1
type t0 = own "In" { n: u64 }
type t1 = own "Out" { n: u64 }
sig g0 = (u64) -> (u64)
sig g1 = (borrow view(token env), &take t0) -> () dest t1
sig g2 = (u64, &take t0, borrow view(fn g1), u64) -> (own(token task), u64)
sig g3 = (borrow view(token task), &mut t1) -> (u8, own(token causes))
inst n0 = app@1/stack/main [] []
inst n1 = app@1/stack/worker [] []
inst n2 = app@1/stack/recurse [] []
fn f0 = n0 g0 {
 slot s0 = t0
 slot s1 = t1
 addr a0 = s0 : t0
 addr a1 = s0 field 0 : u64
 addr a2 = s1 : t1
 addr a3 = s1 field 0 : u64
b0(v0: u64):
 live s0
 live s1
 address a0
 address a1
 address a2
 address a3
 store a1, v0
 v1: u64 = const 65536
 v2: ptr(fn g1) = fnref f1
 v3: ptr(token task), v4: u64 = call rt.spawn[t0, t1] g2 (v1, &a0, v2, v1)
 v5: u8, v6: ptr(token causes) = call rt.join[t1] g3 (v3, &a2)
 v7: u64 = read a3
 return v7
}
fn f1 = n1 g1 {
 addr a0 = v0 : t1
 addr a1 = a0 field 0 : u64
 addr a2 = v2 : t0
 addr a3 = a2 field 0 : u64
b0(v0: ptr(place t1), v1: ptr(token env), v2: ptr(place t0)):
 address a0
 address a1
 address a2
 address a3
 v3: u64 = read a3
 v4: u64 = call f2 g0 (v3)
 store a1, v4
 drop a2 t0
 return
}
fn f2 = n2 g0 {
b0(v0: u64):
 v1: u64 = const 0
 v2: bool = eq v0, v1
 branch v2, b1, b2
b1:
 return v1
b2:
 step
 v3: u64 = const 1
 v4: u64 = sub v0, v3
 v5: u64 = call f2 g0 (v4)
 v6: u64 = add v5, v3
 return v6
}
"#,
    );
    wf::module(&module).unwrap();
    assert_eq!(
        eval::run(&module, FuncId(0), &[6], 1 << 20).outcome,
        eval::Outcome::Returned(vec![6])
    );
    for entry in [FuncId(0), FuncId(2)] {
        let stopped = eval::run(&module, entry, &[1_000_000], 1 << 20);
        assert_eq!(stopped.outcome, eval::Outcome::Stopped("Stack"));
        assert_eq!(stopped.stderr, b"run stop: Stack\n");
        assert!(stopped.trace.is_empty());
    }
}

#[test]
fn cleanup_observer_runs_only_on_its_failure_edge() {
    let before = "core v1
            sig g0 = (u64) -> (u64)
            sig g1 = () -> ()
            inst n0 = app@1/main/f [] []
            inst n1 = app@1/main/observe [] []
            fn f0 = n0 g0 {
            b0(v0: u64):
                v1: u64 = const 1
                v2: u64 = add v0, v1 fail b1
                return v2
            b1:
                propagate
            }
            fn f1 = n1 g1 {
            b0:
                v0: u64 = const 37
                v1: bool, v2: u64 = limit_enter v0
                branch v1, b1, b2
            b1:
                limit_exit
                return
            b2:
                return
            }
        ";
    let after = before.replace("propagate", "call f1 g1 ()\n propagate");
    let (a, b) = (load("before", before), load("after", &after));
    wf::module(&a).unwrap();
    wf::module(&b).unwrap();
    let run = |m, arg| eval::run(m, FuncId(0), &[arg], 4096);
    let (a_ok, b_ok) = (run(&a, 7), run(&b, 7));
    assert_eq!(a_ok.outcome, eval::Outcome::Returned(vec![8]));
    assert_eq!(b_ok.outcome, a_ok.outcome);
    assert_eq!(
        b_ok.peak_reserved, a_ok.peak_reserved,
        "normal input skips the observer"
    );
    let (a_failed, b_failed) = (run(&a, u64::MAX), run(&b, u64::MAX));
    assert_eq!(a_failed.outcome, b_failed.outcome);
    assert!(matches!(b_failed.outcome, eval::Outcome::Failed(_)));
    assert_eq!(
        b_failed.peak_reserved,
        a_failed.peak_reserved + 37,
        "overflow cleanup ran the observer"
    );
}

#[test]
fn glue_pop_stops_on_mismatched_frame_type() {
    let source = r#"core v1
type t0 = scoped "FrameA" { a: u64, b: u64 }
type t1 = scoped "FrameB" { x: u32, y: u32 }
sig g0 = () -> (u64)
sig g1 = (&view t0) -> ()
sig g2 = (u64, &mut t0) -> (bool)
sig g3 = (u64, &mut t1) -> (bool)
inst n0 = app@1/glue/ok [] []
inst n1 = app@1/glue/mismatch [] []
fn f0 = n0 g0 {
  slot s0 = t0
  slot s1 = t0
  addr a0 = s0 : t0
  addr a1 = s0 field 0 : u64
  addr a2 = s0 field 1 : u64
  addr a3 = s1 : t0
  addr a4 = s1 field 0 : u64
  addr a5 = s1 field 1 : u64
b0:
  live s0
  live s1
  address a0
  address a1
  address a2
  address a3
  address a4
  address a5
  v0: u64 = call rt.glue_mark g0 ()
  v1: u64 = const 11
  v2: u64 = const 29
  store a1, v1
  store a2, v2
  call rt.glue_push[t0] g1 (&a0)
  v3: bool = call rt.glue_pop[t0] g2 (v0, &a3)
  v4: u64 = read a4
  v5: u64 = read a5
  v6: u64 = add v4, v5
  dead s1
  dead s0
  return v6
}
fn f1 = n1 g0 {
  slot s0 = t0
  slot s1 = t1
  addr a0 = s0 : t0
  addr a1 = s0 field 0 : u64
  addr a2 = s1 : t1
  addr a3 = s1 field 0 : u32
b0:
  live s0
  live s1
  address a0
  address a1
  address a2
  address a3
  v0: u64 = call rt.glue_mark g0 ()
  v1: u64 = const 77
  store a1, v1
  v2: u32 = const 99
  store a3, v2
  call rt.glue_push[t0] g1 (&a0)
  v3: bool = call rt.glue_pop[t1] g3 (v0, &a2)
  v4: u32 = read a3
  v5: u64 = widen v4
  dead s1
  dead s0
  return v5
}
"#;
    let module = load("glue_pop_mismatch", source);
    wf::module(&module).unwrap();
    assert_eq!(
        eval::run(&module, FuncId(0), &[], 4096).outcome,
        eval::Outcome::Returned(vec![40])
    );
    assert_eq!(
        eval::run(&module, FuncId(1), &[], 4096).outcome,
        eval::Outcome::Stopped("Code")
    );
}
